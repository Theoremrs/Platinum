//! The life of an Incognito session on [`DesktopController`] (§9.2, M09).
//!
//! Ending one destroys the owner's session before the person is moved on. If the
//! owner cannot be told, the session stays open and says so.

use std::sync::mpsc::{TryRecvError, channel};
use std::time::Duration;

use gpui_kit::Context;
use platinum_core::ids::{AccountId, EnvironmentId, ScopedThreadKey};
use platinum_core::stream::RunPhase;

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

impl DesktopController {
    pub fn toggle_incognito(&mut self, cx: &mut Context<Self>) {
        if self.incognito.is_active() {
            self.end_incognito(AfterIncognito::Stay, cx);
        } else {
            self.enter_incognito(cx);
        }
    }

    pub fn enter_incognito(&mut self, cx: &mut Context<Self>) {
        let running = self.active_thread_record().is_some_and(|thread| {
            matches!(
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
        self.incognito.open();
        self.drafts.enter_private();
        self.connections.set_ephemeral_mode(true);
        self.scm.set_ephemeral_mode(true);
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
        let mut requests = Vec::new();
        for key in self.incognito.threads().clone() {
            match self.memory_client(&key.environment_id) {
                Ok(client) => requests.push((key, client)),
                Err(reason) => return self.incognito_not_ended(&reason, then, cx),
            }
        }
        self.incognito_closing = true;
        self.incognito_error = None;
        let (tx, rx) = channel();
        self.runtime_handle().spawn(async move {
            for (key, client) in requests {
                let outcome = client
                    .delete_incognito(key.thread_id.as_str())
                    .await
                    .map_err(|err| err.to_string());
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
                    Ok((key, Ok(_))) => {
                        ctrl.incognito.thread_destroyed(&key);
                        false
                    }
                    Ok((_, Err(reason))) => {
                        ctrl.incognito_not_ended(&reason, then.clone(), cx);
                        true
                    }
                    Err(_) => {
                        ctrl.incognito_closing = false;
                        ctrl.forget_incognito(then.clone(), cx);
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

    fn incognito_not_ended(&mut self, reason: &str, then: AfterIncognito, cx: &mut Context<Self>) {
        tracing::warn!("an Incognito session could not be ended: {reason}");
        self.incognito_closing = false;
        self.incognito_error = Some((
            "Incognito could not be ended because Theorem did not confirm it. It is still on."
                .to_string(),
            then,
        ));
        cx.notify();
    }

    fn forget_incognito(&mut self, then: AfterIncognito, cx: &mut Context<Self>) {
        for (_, before) in std::mem::take(&mut self.private_before) {
            self.catalog.upsert_thread(before);
        }
        self.drafts.leave_private();
        let saved = self.connections.purge_ephemeral_threads();
        self.report_unsaved("the next launch may open another thread", saved);
        let _ = self.scm.purge_ephemeral_review_drafts();
        self.incognito.close();
        self.incognito_closing = false;
        self.incognito_error = None;
        // Errors raised by private turns may quote them.
        self.last_error = None;
        self.expanded_parts.clear();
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
        self.incognito.is_active() && !self.incognito.threads().is_empty()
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
