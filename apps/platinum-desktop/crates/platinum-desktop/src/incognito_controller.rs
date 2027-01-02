//! The life of an Incognito session on [`DesktopController`] (§9.2, M09).
//!
//! Ending one destroys the owner's session before the person is moved on. If the
//! owner cannot be told, the session stays open and says so.

use std::sync::mpsc::{TryRecvError, channel};
use std::time::Duration;

use gpui_kit::Context;
use platinum_core::ids::{AccountId, EnvironmentId, ScopedThreadKey};
use platinum_core::stream::RunPhase;

use crate::ActiveSurface;
use platinum_theorem::chat_client::{TheoremChatClient, WireThreadView};
use platinum_theorem::memory::{MemoryClientError, NEEDS_PERSON, TheoremMemoryClient};

use crate::controller::DesktopController;

/// What the person was doing when the session had to end first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterIncognito {
    Stay,
    SelectThread(ScopedThreadKey),
    SelectEnvironment(EnvironmentId),
    NewThread(Option<String>),
    DeleteThread(ScopedThreadKey),
    SignOut {
        environment: EnvironmentId,
        account: AccountId,
    },
    Quit,
}

/// How long quitting waits for an owner to end a private session.
const EXIT_LIMIT: Duration = Duration::from_secs(2);

impl DesktopController {
    pub fn toggle_incognito(&mut self, cx: &mut Context<Self>) {
        if self.incognito.is_active() {
            self.end_incognito(AfterIncognito::Stay, cx);
        } else {
            self.enter_incognito(cx);
        }
    }

    pub fn enter_incognito(&mut self, cx: &mut Context<Self>) {
        // A run is in flight until its final update, which follows its last event.
        let running = self.active_thread_record().is_some_and(|thread| {
            thread.active_run_id.is_some()
                || matches!(
                    thread.run_phase,
                    RunPhase::Accepted | RunPhase::ProviderActive | RunPhase::SettlementPending
                )
        });
        let refusal = if self.memory.fork.is_some() {
            Some("Leave the comparison before turning Incognito on.")
        } else if running {
            Some("Wait for this reply to finish before turning Incognito on.")
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.last_error = Some(refusal.into());
            cx.notify();
            return;
        }
        // Before the session opens: nothing asks memory anything once it has.
        self.stop_reading(cx);
        self.incognito.open();
        self.begin_isolated_chat();
        self.memory.forget_derived();
        cx.notify();
    }

    /// Destroy the owner's sessions, then this one, then carry on with `then`.
    pub fn end_incognito(&mut self, then: AfterIncognito, cx: &mut Context<Self>) {
        if !self.incognito.is_active() {
            self.after_incognito(then, cx);
            return;
        }
        if self.incognito_closing {
            return;
        }
        if self.incognito.threads().is_empty() {
            self.forget_incognito(then, cx);
            return;
        }
        let requests = match self.ending_requests() {
            Ok(requests) => requests,
            Err(reason) => return self.incognito_not_ended(&reason, None, then, cx),
        };
        self.destroy_sessions(requests, then, cx);
    }

    /// Destroy each thread's session with its owner, stopping at the first refusal.
    fn destroy_sessions(
        &mut self,
        requests: Vec<(ScopedThreadKey, TheoremMemoryClient, TheoremChatClient)>,
        then: AfterIncognito,
        cx: &mut Context<Self>,
    ) {
        self.incognito_closing = true;
        self.incognito_error = None;
        let (tx, rx) = channel();
        // A person who is leaving is not kept waiting on an owner that hangs.
        let limit = (then == AfterIncognito::Quit).then_some(EXIT_LIMIT);
        self.runtime_handle().spawn(async move {
            for (key, client, chat) in requests {
                let deleting = client.delete_incognito(key.thread_id.as_str());
                let deleted = match limit {
                    Some(limit) => {
                        tokio::time::timeout(limit, deleting)
                            .await
                            .unwrap_or_else(|_| {
                                Err(MemoryClientError::Problem {
                                    status: 504,
                                    code: "timeout".into(),
                                    detail: "no answer in time".into(),
                                })
                            })
                    }
                    None => deleting.await,
                };
                let outcome = match deleted {
                    // The owner's own record says where the thread stands now.
                    Ok(_) if limit.is_some() => Ok(None),
                    Ok(_) => Ok(chat.get_thread(&key.thread_id).await.ok().map(Box::new)),
                    Err(err) => Err(Box::new(err)),
                };
                let failed = outcome.is_err();
                let _ = tx.send((key, outcome));
                if failed {
                    break;
                }
            }
        });
        cx.spawn(async move |this, cx| {
            loop {
                let received = rx.try_recv();
                if matches!(received, Err(TryRecvError::Empty)) {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    continue;
                }
                let done = this.update(cx, |ctrl, cx| match received {
                    Ok(ended) => ctrl.incognito_thread_ended(ended, &then, cx),
                    Err(_) => {
                        // The sender also drops on cancellation or panic. Only
                        // explicit acknowledgements can clear private threads.
                        if ctrl.incognito.threads().is_empty() {
                            ctrl.forget_incognito(then.clone(), cx);
                        } else {
                            ctrl.incognito_not_ended(
                                "one or more threads were not confirmed closed",
                                None,
                                then.clone(),
                                cx,
                            );
                        }
                        true
                    }
                });
                if !matches!(done, Ok(false)) {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The clients that destroy each private thread and then read it again.
    fn ending_requests(
        &self,
    ) -> Result<Vec<(ScopedThreadKey, TheoremMemoryClient, TheoremChatClient)>, String> {
        let mut requests = Vec::new();
        for key in self.incognito.threads().clone() {
            let chat = self
                .environments
                .get(&key.environment_id)
                .map(|env| env.client.clone())
                .ok_or("not connected")?;
            let client = self.memory_client(&key.environment_id)?;
            requests.push((key, client, chat));
        }
        Ok(requests)
    }

    /// Take one owner's answer to ending a thread. True stops the wait.
    fn incognito_thread_ended(
        &mut self,
        ended: (
            ScopedThreadKey,
            Result<Option<Box<WireThreadView>>, Box<MemoryClientError>>,
        ),
        then: &AfterIncognito,
        cx: &mut Context<Self>,
    ) -> bool {
        match ended {
            (key, Ok(detail)) => {
                self.incognito.thread_destroyed(&key);
                if let Some(detail) = detail {
                    let fresh = detail.into_domain_thread(key.environment_id.clone());
                    self.private_before.insert(key, fresh);
                }
                false
            }
            (_, Err(err)) => {
                // Refused because it is not the person asking: say how to be one.
                let why = match &*err {
                    MemoryClientError::Problem { code, detail, .. } if code == NEEDS_PERSON => {
                        let how = self.how_to_be_recognised().unwrap_or_default();
                        Some(format!("{detail} {how}").trim_end().to_string())
                    }
                    _ => None,
                };
                self.incognito_not_ended(&err.to_string(), why, then.clone(), cx);
                true
            }
        }
    }

    /// The system is terminating the app and will not wait to be asked again, so
    /// the owners are told now, on the thread that is quitting, for a short while.
    /// A session this misses is ended at the next launch.
    pub fn end_incognito_before_exit(&mut self) {
        // Quitting anyway closes at once.
        if !self.quit_needs_incognito_end() {
            return;
        }
        // Give every connected owner the same exit window. One missing
        // connection or refused request must not prevent the other attempts.
        let requests: Vec<_> = self
            .incognito
            .threads()
            .iter()
            .map(|key| {
                (
                    self.memory_client(&key.environment_id),
                    key.thread_id.clone(),
                )
            })
            .collect();
        let ended = self.runtime_handle().block_on(async {
            tokio::time::timeout(EXIT_LIMIT, async {
                let mut pending = tokio::task::JoinSet::new();
                let mut complete = true;
                for (client, thread) in requests {
                    if let Ok(client) = client {
                        pending.spawn(async move {
                            client.delete_incognito(thread.as_str()).await.is_ok()
                        });
                    } else {
                        complete = false;
                    }
                }
                while let Some(outcome) = pending.join_next().await {
                    complete &= matches!(outcome, Ok(true));
                }
                complete
            })
            .await
        });
        if !matches!(ended, Ok(true)) {
            tracing::warn!("an Incognito session was not confirmed ended before quitting");
        }
    }

    /// `why` is what the person can be told of the reason, when there is one.
    fn incognito_not_ended(
        &mut self,
        reason: &str,
        why: Option<String>,
        then: AfterIncognito,
        cx: &mut Context<Self>,
    ) {
        tracing::warn!("an Incognito session could not be ended: {reason}");
        self.incognito_closing = false;
        let words = if then == AfterIncognito::Quit {
            // The message is beside the composer, so that is where to be.
            self.active_surface = ActiveSurface::Thread;
            let why = why.unwrap_or_else(|| "Theorem did not confirm that it ended.".into());
            format!(
                "Incognito is still on. {why} Nothing from it is recorded, and Theorem ends it \
                 by itself after 30 minutes without activity."
            )
        } else {
            match why {
                Some(why) => format!("Incognito is still on. {why}"),
                None => "Incognito could not be ended because Theorem did not confirm it. It is \
                         still on."
                    .to_string(),
            }
        };
        self.incognito_error = Some((words, then));
        cx.notify();
    }

    /// Leave the session running and carry on with it.
    pub fn stay_in_incognito(&mut self, cx: &mut Context<Self>) {
        self.incognito_error = None;
        cx.notify();
    }

    /// The person has been told the session is still on and has not chosen yet:
    /// asking to quit again means quitting anyway.
    fn told_it_is_still_on_while_quitting(&self) -> bool {
        matches!(self.incognito_error, Some((_, AfterIncognito::Quit)))
    }

    pub(crate) fn begin_isolated_chat(&mut self) {
        self.drafts.enter_private();
        self.connections.set_ephemeral_mode(true);
        self.scm.set_ephemeral_mode(true);
    }

    pub(crate) fn restore_isolated_chat(&mut self) {
        for (key, mut before) in std::mem::take(&mut self.private_before) {
            before.pinned = self.catalog.thread(&key).is_some_and(|t| t.pinned);
            self.catalog.upsert_thread(before);
        }
        self.drafts.leave_private();
        let saved = self.connections.purge_ephemeral_threads();
        self.report_unsaved("the next launch may open another thread", saved);
        let _ = self.scm.purge_ephemeral_review_drafts();
        self.last_error = None;
        self.expanded_parts.clear();
    }

    fn forget_incognito(&mut self, then: AfterIncognito, cx: &mut Context<Self>) {
        self.restore_isolated_chat();
        self.incognito.close();
        self.incognito_closing = false;
        self.incognito_error = None;
        self.after_incognito(then, cx);
        cx.notify();
    }

    fn after_incognito(&mut self, then: AfterIncognito, cx: &mut Context<Self>) {
        match then {
            AfterIncognito::Stay => {}
            AfterIncognito::SelectThread(key) => self.select_thread(key, cx),
            AfterIncognito::SelectEnvironment(environment) => {
                if let Err(err) = self.select_environment(environment, cx) {
                    self.last_error = Some(err.to_string());
                }
            }
            AfterIncognito::NewThread(title) => {
                if let Err(err) = self.create_thread_async(title, cx) {
                    self.last_error = Some(err.to_string());
                }
            }
            AfterIncognito::DeleteThread(key) => {
                if let Err(err) = self.delete_thread(&key, cx) {
                    self.last_error = Some(format!("The thread could not be deleted ({err})."));
                }
            }
            AfterIncognito::SignOut {
                environment,
                account,
            } => self.revoke_account_session(&environment, &account, cx),
            AfterIncognito::Quit => cx.quit(),
        }
    }

    /// Destroy a private session left open by an earlier run of the app.
    pub fn end_stale_private(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.stale_private.clone() else {
            return;
        };
        let client = match self.memory_client(&key.environment_id) {
            Ok(client) => client,
            Err(reason) => {
                self.last_error = Some(format!("The private session could not be ended. {reason}"));
                cx.notify();
                return;
            }
        };
        let (tx, rx) = channel();
        let thread = key.thread_id.as_str().to_string();
        self.runtime_handle().spawn(async move {
            let _ = tx.send(client.delete_incognito(&thread).await.map(|_| ()));
        });
        cx.spawn(async move |this, cx| {
            let outcome = loop {
                match rx.try_recv() {
                    Err(TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    }
                    other => break other,
                }
            };
            let _ = this.update(cx, |ctrl, cx| {
                if matches!(outcome, Ok(Ok(()))) {
                    ctrl.stale_private = None;
                    ctrl.last_error = None;
                } else {
                    ctrl.last_error = Some(
                        "The private session could not be ended. Check Theorem, then try again."
                            .into(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether leaving now must wait for the owner to destroy a session.
    pub fn quit_needs_incognito_end(&self) -> bool {
        self.incognito.is_active()
            && !self.incognito.threads().is_empty()
            && !self.told_it_is_still_on_while_quitting()
    }

    /// An action whose result outlives the session is explained once before it runs.
    pub(crate) fn explain_external_action(&mut self) -> anyhow::Result<()> {
        if !self.incognito.must_warn_external() {
            return Ok(());
        }
        self.incognito.acknowledge_external();
        Err(anyhow::anyhow!(
            "This file stays on your computer after Incognito ends. Choose it again to save it."
        ))
    }
}
