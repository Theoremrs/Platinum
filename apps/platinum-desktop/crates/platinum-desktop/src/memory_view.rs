//! Where memory appears on screen: the Sources section (Settings and onboarding)
//! and the panel beside a conversation. Neither is a page of its own.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement, PathPromptOptions, Render, SharedString, Styled, Subscription,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use platinum_core::ids::EnvironmentId;
use platinum_core::onboarding::IntakeStartingChoice;
use platinum_core::sources::{RemovalProgress, SourceConnectionSummary, SourceStatus, StageCounts};
use platinum_theorem::memory::ReviewRequest;
use platinum_theorem::memory::{
    AdapterInfo, ArchiveAccount, BeliefAssessmentView, BeliefUseView, DiscoveryQueryResponse,
    MixedContentCheck, ReviewQueueItem, SourcePreviewResponse,
};

use crate::controller::DesktopController;
use crate::counted;
use crate::memory_controller::{
    ActiveFork, CHAT_EXPORT, ChosenAdapter, Confirmation, Decision, MemoryAction, MemoryFailure,
    SourceCommand, SourceSetup, value_like,
};
use crate::source_changes::source_changes;

/// Where the view is mounted: onboarding offers only the way in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPlacement {
    Onboarding,
    Settings,
}

pub struct MemorySourcesView {
    controller: Entity<DesktopController>,
    placement: MemoryPlacement,
    answer_value: Entity<InputState>,
    answer_date: Entity<InputState>,
    passphrase: Entity<InputState>,
    /// The question whose written answer is being typed, and the answer it is.
    answering: Option<(String, String)>,
    /// The archive chosen for restore.
    archive: Option<PathBuf>,
    loaded_for: Option<EnvironmentId>,
    _subscriptions: Vec<Subscription>,
}

const CHOICES: [(IntakeStartingChoice, &str, &str); 3] = [
    (
        IntakeStartingChoice::CodingHistory,
        "Coding tools, sessions, your instructions, edits and test results, to learn how you build.",
        "General chats and a profile of your life. Personal material mixed in is marked so you can leave it out.",
    ),
    (
        IntakeStartingChoice::FullHistory,
        "Coding and chat archives, files and other sources you pick.",
        "Anything you do not pick, and anything collected without asking.",
    ),
    (
        IntakeStartingChoice::StartFresh,
        "Normal chat with your memory settings. Add history later from Sources in Settings.",
        "Your past history.",
    ),
];

/// What has happened to a source's items. Nothing is said about a stage that holds
/// none, except that a failed source says how many failed.
fn counts_line(counts: &StageCounts, status: SourceStatus) -> String {
    let stages = [
        (counts.read, "read"),
        (counts.filed, "filed"),
        (counts.searchable, "searchable"),
        (counts.hypotheses_pending, "waiting for review"),
        (counts.held + counts.quarantined, "held"),
        (counts.excluded, "left out"),
        (counts.failed, "failed"),
    ];
    let said: Vec<String> = stages
        .into_iter()
        .filter(|(count, stage)| {
            *count > 0 || (*stage == "failed" && status == SourceStatus::Error)
        })
        .map(|(count, stage)| format!("{count} {stage}"))
        .collect();
    if said.is_empty() {
        "Nothing read yet".to_string()
    } else {
        said.join(" · ")
    }
}

/// A field name from the owner as words.
fn sentence(field: &str) -> String {
    let words = field.replace('_', " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// Connects what was previewed. Off while the owner is still reading; if the
/// reading stopped short, it asks first.
fn connect_button(setup: &SourceSetup, controller: &Entity<DesktopController>) -> Button {
    let id = "platinum-setup-connect";
    match setup.unchecked() {
        Some(unchecked) if setup.unread().is_empty() => confirm_button(
            id,
            "Connect",
            controller,
            Confirmation {
                about: None,
                title: "Connect before everything is checked?".into(),
                detail: format!(
                    "{unchecked} What has not been checked may include things that are not coding work."
                ),
                choices: vec![("Connect anyway".into(), MemoryAction::ConnectUnchecked)],
            },
        ),
        unchecked => action_button(id, "Connect", controller, MemoryAction::Connect)
            .disabled(unchecked.is_some()),
    }
}

/// How far the reading has got, and what was and was not judged.
fn check_lines(id: &str, preview: &SourcePreviewResponse, cx: &App) -> Vec<AnyElement> {
    let block = |name: &str| {
        v_flex()
            .id(SharedString::from(format!("platinum-setup-{name}-{id}")))
            .test_support()
            .gap_1()
    };
    let mut lines = Vec::new();
    if let Some(reading) = preview.reading.as_ref().filter(|reading| !reading.done) {
        let so_far = format!("{} of {} files", reading.files_read, reading.files_total);
        let said = if reading.stopped {
            format!("Reading stopped after {so_far}. Preview again to read the rest.")
        } else {
            format!("Still reading: {so_far}. The counts and list below are not complete yet.")
        };
        let share = reading.files_read as f32 / reading.files_total.max(1) as f32;
        lines.push(
            block("reading")
                .child(
                    Progress::new(SharedString::from(format!("platinum-setup-progress-{id}")))
                        .value(share * 100.0),
                )
                .child(muted(said, cx))
                .into_any_element(),
        );
    }
    let unjudged = preview.mixed_content_check.as_ref().and_then(unjudged_line);
    if let Some(text) = unjudged {
        lines.push(block("unjudged").child(muted(text, cx)).into_any_element());
    }
    lines
}

/// Where the owner says the imported copy is kept.
fn stored(storage_location: &str) -> &'static str {
    match storage_location {
        "local_embedded" => "on this computer",
        "hosted_encrypted" => "encrypted on the server",
        _ => "somewhere Theorem did not name",
    }
}

/// A day, from an owner timestamp.
fn day(at: &str) -> &str {
    at.get(..10).unwrap_or(at)
}

fn place(processing_location: &str) -> &'static str {
    match processing_location {
        "local" => "This computer",
        "paired_device" => "Paired computer",
        "hosted" => "Server",
        _ => "Unknown location",
    }
}

fn adapter_label(adapter: &str) -> String {
    let capitalised = |word: &str| {
        let mut letters = word.chars();
        letters.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(letters).collect()
        })
    };
    adapter
        .split(['_', '-'])
        .map(capitalised)
        .collect::<Vec<_>>()
        .join(" ")
}

fn answer_label(option: &str, habit: bool) -> &'static str {
    match option {
        "confirm" => "Yes",
        "had_to_use" => "I had to use it",
        "dislike" => "I dislike it",
        "it_depends" => "It depends",
        "edit" if habit => "Edit",
        "edit" => "Correct it",
        "skip" => "Skip",
        "always_wrong" => "Always wrong",
        "changed_on" => "It changed on a date",
        "only_here" => "Only here",
        "stop_using" => "Stop using",
        "forget" => "Forget",
        _ => "Answer",
    }
}

/// What a destructive answer does, said before it is done.
fn answer_warning(action: &str) -> Option<&'static str> {
    match action {
        "forget" => Some(
            "Theorem erases this and what was derived from it. Anything independently supported \
             stays. Importing the same material again can bring it back.",
        ),
        "always_wrong" => Some("Theorem marks this as never true and stops asking about it."),
        "stop_using" => Some(
            "Theorem stops using this at once, in answers and drafts. The record of it is kept.",
        ),
        _ => None,
    }
}

fn removal_progress(removal: &RemovalProgress) -> &'static str {
    match removal.state.as_deref() {
        Some("done") => "Removal finished.",
        Some("failed") => "Removal failed.",
        Some(_) => "Removal is running.",
        None if removal.erasure_scheduled => "Removal is scheduled.",
        None => "Access has stopped.",
    }
}

/// The tool and, when the owner knows whose it is, the account.
fn source_title(adapter: &str, account: &str) -> String {
    let tool = adapter_label(adapter);
    // Empty or "default:…" stands for no account having been named.
    if account.trim().is_empty() || account.starts_with("default:") {
        tool
    } else {
        format!("{tool} · {account}")
    }
}

/// What an account brings in a restore, leaving out what it has none of.
fn archive_counts(counts: &std::collections::BTreeMap<String, u64>) -> String {
    let mut other = 0;
    let mut held = Vec::new();
    for (what, count) in counts.iter().filter(|(_, count)| **count > 0) {
        match record_noun(what) {
            Some(noun) => held.push(counted(*count, noun)),
            None => other += *count,
        }
    }
    if other > 0 {
        held.push(counted(other, "other record"));
    }
    if held.is_empty() {
        "nothing".to_string()
    } else {
        held.join(", ")
    }
}

const RECORD_NOUNS: [(&str, &str); 10] = [
    ("sources", "source"),
    ("source_revisions", "imported item"),
    ("spans", "quote"),
    ("relationships", "link"),
    ("claims", "statement"),
    ("justifications", "reason"),
    ("assessments", "judgement"),
    ("beliefs", "belief"),
    ("decisions", "answer"),
    ("exclusions", "exclusion"),
];

/// The owner's name for a kind of record, as a person would say it.
fn record_noun(name: &str) -> Option<&'static str> {
    RECORD_NOUNS
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, said)| *said)
}

/// What a restore leaves as it is, without the kinds there are none of.
fn kept_line(newer: usize, deleted: usize, history: usize) -> String {
    let kept: Vec<String> = [(newer, "newer edit"), (deleted, "deletion")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, noun)| counted(count as u64, noun))
        .collect();
    let mut said = Vec::new();
    if !kept.is_empty() {
        said.push(format!("Kept as they are: {}.", kept.join(", ")));
    }
    if history > 0 {
        said.push(format!(
            "History only: {}.",
            counted(history as u64, "item")
        ));
    }
    said.push("No permissions are restored.".to_string());
    said.join(" ")
}

/// How a comparison came out, leaving out what there is none of.
fn comparison_summary(kept: usize, lost: usize, unresolved: usize, unchanged: u64) -> String {
    let parts = [
        (
            kept as u64,
            "still stands on other evidence",
            "still stand on other evidence",
        ),
        (
            lost as u64,
            "no longer has any support",
            "no longer have any support",
        ),
        (unresolved as u64, "is unresolved", "are unresolved"),
        (unchanged, "is unchanged", "are unchanged"),
    ];
    let mut said = Vec::new();
    for (count, one, many) in parts.into_iter().filter(|(count, ..)| *count > 0) {
        // The first sentence says what is being counted.
        let who = if said.is_empty() {
            counted(count, "conclusion")
        } else {
            count.to_string()
        };
        said.push(format!("{who} {}.", if count == 1 { one } else { many }));
    }
    if said.is_empty() {
        "Nothing to compare.".to_string()
    } else {
        said.join(" ")
    }
}

/// What to say about items that were not judged, if anything.
fn unjudged_line(check: &MixedContentCheck) -> Option<String> {
    if let Some(why) = &check.could_not_check {
        return Some(why.clone());
    }
    if !check.looked {
        return Some("Nothing was checked for personal content.".to_string());
    }
    let items = match check.not_judged {
        0 => return None,
        1 => "1 item is".to_string(),
        n => format!("{n} items are"),
    };
    Some(format!("Could not judge whether {items} coding work."))
}

/// A conclusion as a person reads it.
fn conclusion(view: &BeliefAssessmentView) -> String {
    let name = view
        .predicate_label
        .clone()
        .unwrap_or_else(|| sentence(&view.predicate));
    format!("{name}: {}", view.display_value)
}

const ANSWERED: [(&str, &str); 12] = [
    ("confirm", "confirmed"),
    ("edit", "corrected"),
    ("changed_on", "changed"),
    ("had_to_use", "you had to use"),
    ("dislike", "disliked"),
    ("it_depends", "that depend"),
    ("always_wrong", "always wrong"),
    ("only_here", "only here"),
    ("stop_using", "never to use"),
    ("forget", "forgotten"),
    ("skip", "skipped"),
    ("undo", "undone"),
];

/// What a `decide` action left behind, as it reads after a count.
fn answered(kind: &str) -> Option<&'static str> {
    ANSWERED
        .iter()
        .find(|(key, _)| *key == kind)
        .map(|(_, said)| *said)
}

/// What a source's row says about where and when; the rest is in the opened source.
fn source_line(place: &str, checked: Option<&str>) -> String {
    format!("{place} · last checked {}", checked.map_or("never", day))
}

fn coverage_line(covered: &str, next: Option<&str>) -> String {
    format!(
        "Covers {covered} · next check {}",
        next.map_or("not scheduled", day)
    )
}

fn integrity_line(whole: bool) -> &'static str {
    if whole {
        "Nothing in this file has been damaged."
    } else {
        "This file is damaged and cannot be restored."
    }
}

/// The answers of an account that is not yet the person's: restoring claims it.
fn claimed_answers(said: &[(u64, Option<&str>)], listed: &str) -> String {
    let lead = "If you restore this, you are saying the account is yours. Then";
    match said {
        [(count, Some(word))] => {
            let applies = if *count == 1 { "applies" } else { "apply" };
            format!(
                "{lead} {} you {word} there {applies} here too.",
                counted(*count, "answer")
            )
        }
        _ => format!("{lead} these answers given there apply here too: {listed}."),
    }
}

/// What a restore would do with the answers given before the export.
fn earlier_answer_lines(account: &ArchiveAccount) -> Vec<String> {
    let Some(answers) = &account.earlier_answers else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    let mut said: Vec<String> = Vec::new();
    let mut kinds = Vec::new();
    let mut other = 0;
    for held in answers.will_apply.iter().filter(|held| held.count > 0) {
        kinds.push((held.count, answered(&held.kind)));
        match answered(&held.kind) {
            Some(word) => said.push(format!("{} {word}", held.count)),
            None => other += held.count,
        }
    }
    if other > 0 {
        said.push(counted(other, "other answer"));
    }
    if !said.is_empty() {
        lines.push(if account.own == Some(false) {
            claimed_answers(&kinds, &said.join(", "))
        } else {
            format!("Earlier answers that will apply: {}.", said.join(", "))
        });
    }
    if answers.history_only > 0 {
        lines.push(format!(
            "{} kept as history, because you have already answered here.",
            counted(answers.history_only, "answer")
        ));
    }
    lines
}

/// What saying yes to a restore says, naming accounts that are not the person's.
fn restore_detail(accounts: &[ArchiveAccount]) -> String {
    let others: Vec<&str> = accounts
        .iter()
        .filter(|account| account.own == Some(false))
        .map(|account| account.label.as_str())
        .collect();
    if others.is_empty() {
        "Its contents become yours as listed above.".to_string()
    } else {
        format!(
            "Restoring says these accounts are yours: {}. Their contents and earlier answers \
             become yours as listed above.",
            others.join(", ")
        )
    }
}

fn muted(text: impl Into<SharedString>, cx: &App) -> gpui_kit::Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn card<Id: Into<SharedString>>(
    id: Id,
    cx: &App,
) -> impl ParentElement + IntoElement + Styled + use<Id> {
    v_flex()
        .id(id.into())
        .test_support()
        .w_full()
        .p_2()
        .gap_1()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
}

/// A button that asks the controller to do `action`, or to confirm it first.
fn action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    controller: &Entity<DesktopController>,
    action: MemoryAction,
) -> Button {
    let controller = controller.clone();
    Button::new(id.into())
        .small()
        .outline()
        .label(label.into())
        .on_click(move |_, _, cx| {
            controller.update(cx, |ctrl, cx| ctrl.run_memory(action.clone(), cx));
        })
}

fn confirm_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    controller: &Entity<DesktopController>,
    confirmation: Confirmation,
) -> Button {
    let controller = controller.clone();
    Button::new(id.into())
        .small()
        .outline()
        .label(label.into())
        .on_click(move |_, _, cx| {
            controller.update(cx, |ctrl, cx| ctrl.ask_memory(confirmation.clone(), cx));
        })
}

/// A pending yes-or-no with its choices.
fn confirm_card(
    confirmation: &Confirmation,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let cancel = controller.clone();
    card("platinum-memory-confirm", cx)
        .border_color(theme.warning)
        .child(
            div()
                .text_xs()
                .font_semibold()
                .child(confirmation.title.clone()),
        )
        .child(muted(confirmation.detail.clone(), cx))
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(
                    confirmation
                        .choices
                        .iter()
                        .enumerate()
                        .map(|(ix, (label, action))| {
                            action_button(
                                format!("platinum-memory-confirm-{ix}"),
                                label.clone(),
                                controller,
                                action.clone(),
                            )
                        }),
                )
                .child(
                    Button::new("platinum-memory-cancel")
                        .small()
                        .outline()
                        .label("Cancel")
                        .on_click(move |_, _, cx| {
                            cancel.update(cx, |ctrl, cx| ctrl.dismiss_confirmation(cx));
                        }),
                ),
        )
        .into_any_element()
}

/// The failure with its retry, the pending yes-or-no, and the last outcome.
pub fn memory_notices(controller: &Entity<DesktopController>, cx: &App) -> Vec<AnyElement> {
    let memory = &controller.read(cx).memory;
    let theme = cx.theme();
    let mut out = Vec::new();
    let ctrl = controller.read(cx);
    if let Some((standing, words)) = ctrl
        .active_environment
        .as_ref()
        .and_then(|environment| ctrl.recognition.notice(environment))
    {
        let dismiss = controller.clone();
        out.push(
            card("platinum-recognition", cx)
                .child(div().text_xs().child(words))
                .when(standing.dismissable(), |card| {
                    card.child(
                        h_flex().child(
                            Button::new("platinum-recognition-dismiss")
                                .small()
                                .outline()
                                .label("Got it")
                                .on_click(move |_, _, cx| {
                                    dismiss.update(cx, |ctrl, cx| {
                                        if let Err(err) = ctrl.recognition.dismiss(standing) {
                                            ctrl.last_error =
                                                Some(format!("That could not be saved ({err})."));
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                    )
                })
                .into_any_element(),
        );
    }
    if let Some(failure) = &memory.failure {
        let dismiss = controller.clone();
        out.push(
            card("platinum-memory-failure", cx)
                .border_color(theme.danger)
                .child(div().text_xs().child(failure.message.clone()))
                .child(
                    h_flex()
                        .gap_2()
                        .when_some(failure.retry.clone(), |row, retry| {
                            row.child(action_button(
                                "platinum-memory-retry",
                                "Retry",
                                controller,
                                retry,
                            ))
                        })
                        .child(
                            Button::new("platinum-memory-dismiss")
                                .small()
                                .outline()
                                .label("Dismiss")
                                .on_click(move |_, _, cx| {
                                    dismiss.update(cx, |ctrl, cx| {
                                        ctrl.memory.failure = None;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .into_any_element(),
        );
    }
    let general = memory.confirmation.as_ref().filter(|c| c.about.is_none());
    if let Some(confirmation) = general {
        out.push(confirm_card(confirmation, controller, cx));
    }
    if let Some(notice) = &memory.notice {
        out.push(muted(notice.clone(), cx).into_any_element());
    }
    out
}

impl MemorySourcesView {
    pub fn new(
        controller: Entity<DesktopController>,
        placement: MemoryPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let answer_value =
            cx.new(|cx| InputState::new(window, cx).placeholder("What is right instead?"));
        let answer_date =
            cx.new(|cx| InputState::new(window, cx).placeholder("Date it changed (YYYY-MM-DD)"));
        let passphrase = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Passphrase (optional)")
        });
        let observe = cx.observe(&controller, |_, _, cx| cx.notify());
        Self {
            controller,
            placement,
            answer_value,
            answer_date,
            passphrase,
            answering: None,
            archive: None,
            loaded_for: None,
            _subscriptions: vec![observe],
        }
    }

    /// Ask the owner for what this view shows, once per connection it is shown on.
    fn load_once(&mut self, cx: &mut Context<Self>) {
        let ctrl = self.controller.read(cx);
        if self.placement != MemoryPlacement::Settings
            || ctrl.incognito.is_active()
            || ctrl.active_environment == self.loaded_for
        {
            return;
        }
        self.loaded_for = ctrl.active_environment.clone();
        if self.loaded_for.is_some() {
            let controller = self.controller.clone();
            cx.defer(move |cx| {
                controller.update(cx, |ctrl, cx| {
                    ctrl.run_memory(MemoryAction::CheckNode, cx);
                    ctrl.run_memory(MemoryAction::LoadSources, cx);
                    ctrl.run_memory(MemoryAction::LoadReviews, cx);
                    ctrl.run_memory(MemoryAction::LoadSettings, cx);
                });
            });
        }
    }

    fn choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ctrl = self.controller.read(cx);
        let chosen = ctrl.onboarding.record().starting_choice;
        let controller = self.controller.clone();
        RadioGroup::vertical("platinum-onboard-choice")
            .w_full()
            .selected_index(
                CHOICES
                    .iter()
                    .position(|(choice, ..)| chosen == Some(*choice)),
            )
            .on_click(move |ix, _, cx| {
                let choice = CHOICES[*ix].0;
                controller.update(cx, |ctrl, cx| ctrl.choose_starting_intake(choice, cx));
            })
            .children(CHOICES.iter().map(|(choice, permits, leaves_out)| {
                // The kit's label column is as wide as the whole radio, beside the
                // indicator, so the text would pass the edge by the indicator's width.
                Radio::new(choice.title())
                    .label(choice.title())
                    .w_full()
                    .pr_6()
                    .when(chosen == Some(*choice), |radio| {
                        radio
                            .child(muted(format!("Includes: {permits}"), cx))
                            .child(muted(format!("Leaves out: {leaves_out}"), cx))
                    })
            }))
    }

    fn setup(&self, setup: &SourceSetup, cx: &mut Context<Self>) -> impl IntoElement {
        let ctrl = self.controller.read(cx);
        let adapters = ctrl.memory.adapters.clone();
        let here = ctrl.runs_on_this_computer(&setup.environment);
        let loading = ctrl.memory.is_busy(&MemoryAction::LoadAdapters);
        let waiting = setup.store_waits > 0;
        let working = waiting
            || ctrl.memory.is_busy(&MemoryAction::Preview)
            || ctrl.memory.is_busy(&MemoryAction::Connect);
        let coding_only = setup.preset == IntakeStartingChoice::CodingHistory;
        let offered: Vec<AdapterInfo> = adapters
            .iter()
            .flat_map(|found| found.adapters.iter())
            .filter(|adapter| !coding_only || adapter.kind == "coding")
            .cloned()
            .collect();
        let previewed = setup.chosen.values().any(|chosen| chosen.preview.is_some());
        let cancel = self.controller.clone();
        let remote = self.controller.clone();

        card("platinum-setup", cx)
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child("What may Theorem read?"),
            )
            .when(loading, |el| el.child(muted("Asking what can be read…", cx)))
            .children(waiting.then(|| {
                // The third wait ends twelve seconds in.
                let (id, said) = if setup.store_waits < 3 {
                    (
                        "platinum-setup-waiting",
                        "Theorem is still starting. Trying the preview again shortly…",
                    )
                } else {
                    (
                        "platinum-setup-waiting-long",
                        "Theorem is still opening your memory. A large memory can take several \
                         minutes. Still trying…",
                    )
                };
                v_flex().id(id).test_support().child(muted(said, cx))
            }))
            .when(!loading && adapters.is_some() && offered.is_empty(), |el| {
                el.child(muted("This server offers nothing to import for this choice.", cx))
            })
            .children(
                offered
                    .into_iter()
                    .map(|adapter| self.adapter_row(setup, adapter, cx).into_any_element())
                    .collect::<Vec<_>>(),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .when(here, |el| {
                        el.child(
                            Checkbox::new("platinum-setup-remote")
                                .checked(setup.allow_remote_model)
                                .label("Let a remote model read this")
                                .on_click(move |checked, _, cx| {
                                    let allow = *checked;
                                    remote.update(cx, |ctrl, cx| {
                                        ctrl.edit_setup(
                                            |setup| {
                                                setup.allow_remote_model = allow;
                                                for chosen in setup.chosen.values_mut() {
                                                    chosen.preview = None;
                                                }
                                            },
                                            cx,
                                        );
                                    });
                                }),
                        )
                    }),
            )
            .child(muted(
                if setup.allow_remote_model {
                    "Theorem keeps the material here. What it uses in an answer is sent to the model's provider."
                } else {
                    "Without that permission this is used only with a model running on this computer."
                },
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        action_button(
                            "platinum-setup-preview",
                            "Preview",
                            &self.controller,
                            MemoryAction::Preview,
                        )
                        .loading(working && !previewed),
                    )
                    .when(previewed, |row| {
                        row.child(connect_button(setup, &self.controller).primary().loading(working))
                    })
                    .child(
                        Button::new("platinum-setup-cancel")
                            .small()
                            .outline()
                            .label("Cancel")
                            .on_click(move |_, _, cx| {
                                cancel.update(cx, |ctrl, cx| ctrl.cancel_setup(cx));
                            }),
                    ),
            )
    }

    fn adapter_row(
        &self,
        setup: &SourceSetup,
        adapter: AdapterInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = adapter.id.clone();
        let chosen = setup.chosen.get(&id);
        let toggle = self.controller.clone();
        let toggle_id = id.clone();
        let mut row = v_flex().w_full().gap_1().child(
            Checkbox::new(SharedString::from(format!("platinum-setup-adapter-{id}")))
                .checked(chosen.is_some())
                .disabled(!adapter.available)
                .label(adapter.label.clone())
                .on_click(move |checked, _, cx| {
                    let (on, id) = (*checked, toggle_id.clone());
                    toggle.update(cx, |ctrl, cx| {
                        ctrl.edit_setup(
                            |setup| {
                                if on {
                                    setup.chosen.entry(id).or_default();
                                } else {
                                    setup.chosen.remove(&id);
                                }
                            },
                            cx,
                        );
                    });
                }),
        );
        if let Some(reason) = adapter
            .unavailable_reason
            .clone()
            .filter(|_| !adapter.available)
        {
            row = row.child(muted(reason, cx));
        }
        let Some(chosen) = chosen else {
            return row;
        };
        row = row.child(self.adapter_options(&adapter, chosen, cx));
        if let Some(preview) = &chosen.preview {
            row = row.child(self.preview_card(&id, chosen, preview, cx));
        }
        row
    }

    /// The folders or file a chosen tool reads, and whether to keep up with it.
    fn adapter_options(
        &self,
        adapter: &AdapterInfo,
        chosen: &ChosenAdapter,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = adapter.id.clone();
        let pick = self.controller.clone();
        let pick_id = id.clone();
        let keep = self.controller.clone();
        let keep_id = id.clone();
        v_flex()
            .pl_5()
            .gap_1()
            .children(chosen.roots.iter().map(|root| {
                let kind = if id == CHAT_EXPORT { "File" } else { "Folder" };
                muted(format!("{kind}: {}", root.display()), cx).into_any_element()
            }))
            .when(chosen.roots.is_empty() && id != CHAT_EXPORT, |el| {
                el.child(muted(
                    "Folder: where this tool usually keeps its sessions",
                    cx,
                ))
            })
            .child(
                h_flex().child(
                    Button::new(SharedString::from(format!("platinum-setup-root-{id}")))
                        .small()
                        .outline()
                        .label(if id == CHAT_EXPORT {
                            "Choose export file…"
                        } else {
                            "Choose folder…"
                        })
                        .on_click(move |_, _, cx| pick_roots(&pick, pick_id.clone(), cx)),
                ),
            )
            .child(
                Checkbox::new(SharedString::from(format!("platinum-setup-keep-{id}")))
                    .checked(chosen.keep_up_to_date)
                    .disabled(adapter.transport != "live")
                    .label("Keep up to date")
                    .on_click(move |checked, _, cx| {
                        let (on, id) = (*checked, keep_id.clone());
                        keep.update(cx, |ctrl, cx| {
                            ctrl.edit_setup(
                                |setup| {
                                    if let Some(chosen) = setup.chosen.get_mut(&id) {
                                        chosen.keep_up_to_date = on;
                                    }
                                },
                                cx,
                            );
                        });
                    }),
            )
    }

    /// What one tool holds, and what of it to leave out.
    fn preview_card(
        &self,
        id: &str,
        chosen: &ChosenAdapter,
        preview: &SourcePreviewResponse,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = id.to_string();
        let counts = preview
            .approx_counts
            .iter()
            .map(|(what, count)| format!("about {count} {what}"))
            .collect::<Vec<_>>()
            .join(", ");
        let dates = match (
            &preview.date_coverage.earliest,
            &preview.date_coverage.latest,
        ) {
            (Some(from), Some(to)) => format!("{} to {}", day(from), day(to)),
            _ => "dates unknown".to_string(),
        };
        let items = preview_items(preview);
        let left_out = chosen.excluded.len();
        card(format!("platinum-setup-preview-{id}"), cx)
            .child(div().text_xs().child(format!("{counts} · {dates}")))
            .children(check_lines(&id, preview, cx))
            .child(muted(
                format!(
                    "Kept {} · read on: {}{}",
                    stored(&preview.storage_location),
                    place(&preview.processing_location),
                    if preview.remote_processing_disclosed {
                        " · a remote model may read it"
                    } else {
                        ""
                    }
                ),
                cx,
            ))
            .children(
                preview
                    .overlaps
                    .iter()
                    .map(|text| muted(format!("Already held: {text}"), cx)),
            )
            .children(
                preview
                    .sensitive_warnings
                    .iter()
                    .map(|text| muted(format!("Sensitive: {text}"), cx)),
            )
            .children(items.into_iter().enumerate().map(|(ix, (item, what))| {
                let controller = self.controller.clone();
                let adapter = id.clone();
                Checkbox::new(SharedString::from(format!(
                    "platinum-setup-exclude-{id}-{ix}"
                )))
                .checked(chosen.excluded.contains(&item))
                .label(format!("Leave out: {what}"))
                .on_click(move |checked, _, cx| {
                    let (out, item, adapter) = (*checked, item.clone(), adapter.clone());
                    controller.update(cx, |ctrl, cx| {
                        ctrl.edit_setup(
                            |setup| {
                                if let Some(chosen) = setup.chosen.get_mut(&adapter) {
                                    if out {
                                        chosen.excluded.insert(item);
                                    } else {
                                        chosen.excluded.remove(&item);
                                    }
                                }
                            },
                            cx,
                        );
                    });
                })
            }))
            .when(left_out > 0, |el| {
                el.child(muted(
                    format!("{} will be left out.", counted(left_out, "item")),
                    cx,
                ))
            })
    }

    /// How far removing a source's material has got, and what stays.
    fn removal_card(
        &self,
        id: &str,
        removal: RemovalProgress,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = id.to_string();
        let progress = removal_progress(&removal);
        let derived = match removal.derivatives_cleared {
            Some(true) => "cleared",
            Some(false) => "not yet cleared",
            None => "unknown",
        };
        let backups = removal
            .pending_backups
            .map_or("unknown".to_string(), |count| count.to_string());
        let survivors = if removal.surviving_records.is_empty() {
            "Nothing from it has other support.".to_string()
        } else {
            format!(
                "Kept because something else supports it: {}.",
                counted(removal.surviving_records.len(), "record")
            )
        };
        card(format!("src-removal-{id}"), cx)
            .child(div().text_xs().child(progress))
            .child(muted(
                format!("Derived material: {derived} · backup copies waiting: {backups}"),
                cx,
            ))
            .child(muted(survivors, cx))
            .when_some(removal.error, |el, error| el.child(muted(error, cx)))
            .when(removal.unchecked, |el| {
                el.child(muted(
                    "The removal could not be checked. What is shown may be out of date.",
                    cx,
                ))
                .child(h_flex().child(action_button(
                    format!("src-removal-check-{id}"),
                    "Check again",
                    &self.controller,
                    MemoryAction::CheckRemoval { source: id.clone() },
                )))
            })
    }

    fn source_actions(
        &self,
        source: &SourceConnectionSummary,
        name: &str,
    ) -> impl IntoElement + use<> {
        let id = source.id.clone();
        let controller = &self.controller;
        let status = source.status;
        let working = matches!(status, SourceStatus::Active | SourceStatus::Paused);
        let command = |command| MemoryAction::Control {
            source: id.clone(),
            command,
        };
        let review = {
            let controller = controller.clone();
            let id = id.clone();
            Button::new(SharedString::from(format!("src-review-{id}")))
                .small()
                .outline()
                .label("Review assumptions")
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    controller.update(cx, |ctrl, cx| {
                        ctrl.memory.review_source = Some(id);
                        ctrl.run_memory(MemoryAction::LoadReviews, cx);
                    });
                })
        };

        h_flex()
                    .gap_2()
                    .flex_wrap()
                    .when(status == SourceStatus::Active, |row| {
                        row.child(action_button(
                            format!("src-sync-{id}"),
                            "Sync now",
                            controller,
                            MemoryAction::Sync { source: id.clone() },
                        ))
                        .child(action_button(
                            format!("src-pause-{id}"),
                            "Pause",
                            controller,
                            command(SourceCommand::Pause),
                        ))
                    })
                    .when(status == SourceStatus::Paused, |row| {
                        row.child(action_button(
                            format!("src-resume-{id}"),
                            "Resume",
                            controller,
                            command(SourceCommand::Resume),
                        ))
                    })
                    .child({
                let controller = controller.clone();
                let id = id.clone();
                Button::new(SharedString::from(format!("src-open-{id}")))
                    .small()
                    .outline()
                    .label("What changed")
                    .on_click(move |_, _, cx| {
                        controller.update(cx, |ctrl, cx| ctrl.toggle_source(&id, cx));
                    })
            })
            .child(review)
                    .when(source.adapter == CHAT_EXPORT, |row| {
                        let controller = controller.clone();
                        row.child(
                            Button::new(SharedString::from(format!("src-newer-{id}")))
                                .small()
                                .outline()
                                .label("Import a newer export…")
                                .on_click(move |_, _, cx| {
                                    controller.update(cx, |ctrl, cx| {
                                        ctrl.begin_setup(
                                            IntakeStartingChoice::FullHistory,
                                            None,
                                            cx,
                                        );
                                        ctrl.edit_setup(
                                            |setup| {
                                                setup.chosen.entry(CHAT_EXPORT.into()).or_default();
                                            },
                                            cx,
                                        );
                                    });
                                }),
                        )
                    })
                    .when(working || status == SourceStatus::Error, |row| {
                        row.child(confirm_button(
                            format!("src-disconnect-{id}"),
                            "Disconnect…",
                            controller,
                            Confirmation {
                                about: Some(id.clone()),
                                title: format!("Disconnect {name}?"),
                                detail: "Theorem stops reading it and forgets how to reach it. Choose whether the history already imported stays.".into(),
                                choices: vec![
                                    (
                                        "Keep history".into(),
                                        command(SourceCommand::Disconnect { keep_history: true }),
                                    ),
                                    (
                                        "Remove its contributions".into(),
                                        command(SourceCommand::Disconnect { keep_history: false }),
                                    ),
                                ],
                            },
                        ))
                    })
                    .when(!matches!(status, SourceStatus::Stopped | SourceStatus::Erasing), |row| {
                        row.child(confirm_button(
                            format!("src-stop-{id}"),
                            "Stop using…",
                            controller,
                            Confirmation {
                                about: Some(id.clone()),
                                title: format!("Stop using the history from {name}?"),
                                detail: "Theorem stops using it at once, in answers and drafts. The imported copy stays until you remove it.".into(),
                                choices: vec![("Stop using".into(), command(SourceCommand::StopUsing))],
                            },
                        ))
                    })
                    .when(status != SourceStatus::Erasing, |row| {
                        row.child(confirm_button(
                            format!("src-erase-{id}"),
                            "Remove imported data…",
                            controller,
                            Confirmation {
                                about: Some(id.clone()),
                                title: format!("Remove the data imported from {name}?"),
                                detail: "Theorem stops using it and schedules it for erasure. Records another source also supports are kept, and listed.".into(),
                                choices: vec![("Remove".into(), command(SourceCommand::Remove))],
                            },
                        ))
                    })
    }

    fn source_row(&self, source: &SourceConnectionSummary, cx: &mut Context<Self>) -> AnyElement {
        let ctrl = self.controller.read(cx);
        let id = source.id.clone();
        let offline = ctrl.memory.sources.offline;
        let run = ctrl.memory.runs.get(&id).map(|run| {
            let last = run
                .events
                .last()
                .map(|event| event.disposition.replace('_', " "))
                .unwrap_or_else(|| "starting".to_string());
            if run.completed {
                format!(
                    "Last import finished ({})",
                    counted(run.events.len(), "step")
                )
            } else {
                format!("Importing: {last} ({})", counted(run.events.len(), "step"))
            }
        });
        let covered = source
            .covered_intervals
            .iter()
            .map(|c| c.end.as_str())
            .max()
            .and_then(|latest| {
                let start = source
                    .covered_intervals
                    .iter()
                    .map(|c| c.start.as_str())
                    .min()?;
                Some(format!("{} to {}", day(start), day(latest)))
            })
            .unwrap_or_else(|| "nothing yet".to_string());
        let counts = &source.counts;
        let status = source.status;
        let opened = ctrl.memory.opened_source.as_deref() == Some(id.as_str());
        let changes = opened.then(|| source_changes(&self.controller, source, cx));
        let name = adapter_label(&source.adapter);
        let asking = ctrl
            .memory
            .confirmation
            .as_ref()
            .filter(|confirmation| confirmation.about.as_deref() == Some(id.as_str()))
            .map(|confirmation| confirm_card(confirmation, &self.controller, cx));

        card(format!("src-row-{id}"), cx)
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .child(source_title(&source.adapter, &source.account_ref)),
                    )
                    .child(div().text_xs().child(format!(
                        "{}{}",
                        status.label(),
                        if source.keep_up_to_date {
                            " · kept up to date"
                        } else {
                            ""
                        }
                    ))),
            )
            .child(muted(
                source_line(
                    place(&source.processing_location),
                    source.last_success_at.as_deref(),
                ),
                cx,
            ))
            .children(opened.then(|| {
                div()
                    .id(SharedString::from(format!("src-coverage-{id}")))
                    .test_support()
                    .child(muted(
                        coverage_line(&covered, source.next_check_at.as_deref()),
                        cx,
                    ))
            }))
            .child(muted(counts_line(counts, status), cx))
            .when(offline, |el| {
                el.child(muted("Offline: this is the last known coverage.", cx))
            })
            .when_some(run, |el, run| el.child(muted(run, cx)))
            .children(source.gaps.iter().map(|gap| {
                muted(
                    format!(
                        "Gap {} to {}: {}",
                        day(&gap.start),
                        day(&gap.end),
                        gap.reason
                    ),
                    cx,
                )
            }))
            .children(source.actionable_errors.iter().map(|error| {
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(error.message.clone())
            }))
            .when_some(source.removal.clone(), |el, removal| {
                el.child(self.removal_card(&id, removal, cx))
            })
            .child(self.source_actions(source, &name))
            .children(changes)
            .children(asking)
            .into_any_element()
    }

    fn review_row(&self, ix: usize, item: &ReviewQueueItem, cx: &mut Context<Self>) -> AnyElement {
        if let Some(request) = &item.request {
            return self.request_row(ix, item, request, cx);
        }
        let habit = item.answer_kind == "habit";
        let issue = item.issue_key.clone();
        let revision = item.current_assessment.revision;
        let current = item.current_assessment.value.clone();
        let conflict = self
            .controller
            .read(cx)
            .memory
            .review_conflicts
            .get(&issue)
            .cloned();
        let answering = self
            .answering
            .as_ref()
            .filter(|(key, _)| *key == issue)
            .map(|(_, action)| action.clone());
        let view = cx.entity();
        card(format!("platinum-review-{ix}"), cx)
            .child(div().text_xs().font_semibold().child(item.prompt.clone()))
            .child(muted(
                format!(
                    "Now: {} · {} · {} · affects {}",
                    item.current_assessment.display_value,
                    item.evidence_summary,
                    item.why_now,
                    counted(item.affected_decisions_count, "decision")
                ),
                cx,
            ))
            .when_some(conflict, |el, text| el.child(div().text_xs().child(text)))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .children(item.options.iter().map(|option| {
                        let id = format!("review-{ix}-{option}");
                        let label = answer_label(option, habit);
                        let decision = Decision {
                            issue_key: issue.clone(),
                            action: option.clone(),
                            expected_revision: revision,
                            new_value: None,
                            effective_from: None,
                            asked: Default::default(),
                        };
                        if matches!(option.as_str(), "edit" | "changed_on") {
                            let view = view.clone();
                            let issue = issue.clone();
                            let option = option.clone();
                            return Button::new(SharedString::from(id))
                                .small()
                                .outline()
                                .label(label)
                                .on_click(move |_, window, cx| {
                                    let pending = (issue.clone(), option.clone());
                                    view.update(cx, |this, cx| {
                                        this.answering = Some(pending);
                                        this.answer_value
                                            .update(cx, |input, cx| input.focus(window, cx));
                                        cx.notify();
                                    });
                                });
                        }
                        match answer_warning(option) {
                            Some(warning) => confirm_button(
                                id,
                                format!("{label}…"),
                                &self.controller,
                                Confirmation {
                                    about: None,
                                    title: format!("{label}: {}", item.prompt),
                                    detail: warning.to_string(),
                                    choices: vec![(
                                        label.to_string(),
                                        MemoryAction::Decide(decision),
                                    )],
                                },
                            ),
                            None => action_button(
                                id,
                                label,
                                &self.controller,
                                MemoryAction::Decide(decision),
                            ),
                        }
                    })),
            )
            .when_some(answering, |el, action| {
                let dated = action == "changed_on";
                let value = self.answer_value.clone();
                let date = self.answer_date.clone();
                let controller = self.controller.clone();
                el.child(Input::new(&self.answer_value).small())
                    .when(dated, |el| el.child(Input::new(&self.answer_date).small()))
                    .child(
                        h_flex().child(
                            Button::new("platinum-review-save")
                                .small()
                                .primary()
                                .label("Save answer")
                                .on_click(move |_, _, cx| {
                                    let text = value.read(cx).value().trim().to_string();
                                    let from = date.read(cx).value().trim().to_string();
                                    if text.is_empty() || (dated && from.is_empty()) {
                                        return;
                                    }
                                    let new_value = match value_like(&current, &text) {
                                        Ok(value) => value,
                                        Err(reason) => {
                                            return controller.update(cx, |ctrl, cx| {
                                                ctrl.memory.failure = Some(MemoryFailure {
                                                    message: reason.to_string(),
                                                    retry: None,
                                                });
                                                cx.notify();
                                            });
                                        }
                                    };
                                    let decision = Decision {
                                        issue_key: issue.clone(),
                                        action: action.clone(),
                                        expected_revision: revision,
                                        new_value: Some(new_value),
                                        effective_from: dated.then_some(from),
                                        asked: Default::default(),
                                    };
                                    controller.update(cx, |ctrl, cx| {
                                        ctrl.run_memory(MemoryAction::Decide(decision), cx);
                                    });
                                }),
                        ),
                    )
            })
            .into_any_element()
    }

    /// Something asked for that only the person can agree to: what was asked,
    /// who says they asked, and the two answers.
    fn request_row(
        &self,
        ix: usize,
        item: &ReviewQueueItem,
        request: &ReviewRequest,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let answer = |action: &str, asked| Decision {
            issue_key: item.issue_key.clone(),
            action: action.to_string(),
            expected_revision: item.current_assessment.revision,
            new_value: None,
            effective_from: None,
            asked,
        };
        let action = request.answer["action"].as_str().unwrap_or_default();
        let agree = MemoryAction::Decide(answer(action, request.answer.clone()));
        let agree_id = format!("review-{ix}-agree");
        let agree = match answer_warning(action) {
            Some(warning) => confirm_button(
                agree_id,
                "Agree…",
                &self.controller,
                Confirmation {
                    about: None,
                    title: item.prompt.clone(),
                    detail: warning.to_string(),
                    choices: vec![(answer_label(action, false).to_string(), agree)],
                },
            ),
            None => action_button(agree_id, "Agree", &self.controller, agree),
        };
        card(format!("platinum-review-{ix}"), cx)
            .child(div().text_xs().font_semibold().child(item.prompt.clone()))
            .child(muted(
                format!(
                    "Now: {} · {}",
                    item.current_assessment.display_value, item.why_now
                ),
                cx,
            ))
            .child(
                div()
                    .id(SharedString::from(format!("review-{ix}-asked-by")))
                    .test_support()
                    .child(muted(
                        format!(
                            "\u{201c}{}\u{201d} is what the agent calls itself, not proof of who it is.",
                            request.asked_by
                        ),
                        cx,
                    )),
            )
            .child(
                h_flex().gap_2().child(agree).child(action_button(
                    format!("review-{ix}-no"),
                    "No",
                    &self.controller,
                    MemoryAction::Decide(answer("skip", Default::default())),
                )),
            )
            .into_any_element()
    }

    fn export_archive(&self, cx: &mut Context<Self>) {
        let passphrase = self.passphrase.read(cx).value().to_string();
        let controller = self.controller.clone();
        let directory = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
        let chosen = cx.prompt_for_new_path(&directory, Some("theorem-memory.theorem-archive"));
        cx.spawn(async move |_, cx| {
            let outcome = chosen.await;
            controller.update(cx, |ctrl, cx| match outcome {
                Ok(Ok(Some(path))) => ctrl.run_memory(
                    MemoryAction::Export {
                        path,
                        passphrase: (!passphrase.is_empty()).then_some(passphrase),
                    },
                    cx,
                ),
                Ok(Err(err)) => {
                    ctrl.last_error = Some(format!("The save dialog could not open ({err})."));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    fn choose_archive(&mut self, cx: &mut Context<Self>) {
        // Whatever was previewed belonged to the previous choice.
        self.archive = None;
        self.controller
            .update(cx, |ctrl, cx| ctrl.forget_restore_preview(cx));
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.pop() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.archive = Some(path);
                this.check_archive(cx);
            });
        })
        .detach();
    }

    fn check_archive(&self, cx: &mut Context<Self>) {
        let Some(path) = self.archive.clone() else {
            return;
        };
        let passphrase = self.passphrase.read(cx).value().to_string();
        self.controller.update(cx, |ctrl, cx| {
            ctrl.run_memory(
                MemoryAction::PreviewRestore {
                    path,
                    passphrase: (!passphrase.is_empty()).then_some(passphrase),
                },
                cx,
            );
        });
    }

    fn archive_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let archive = self.controller.read(cx).memory.archive.clone();
        let export = cx.listener(|this, _, _, cx| this.export_archive(cx));
        let choose = cx.listener(|this, _, _, cx| this.choose_archive(cx));
        let recheck = cx.listener(|this, _, _, cx| this.check_archive(cx));
        v_flex()
            .w_full()
            .gap_1()
            .child(div().text_sm().font_semibold().child("Export and restore"))
            .child(Input::new(&self.passphrase).small())
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("platinum-archive-export")
                            .small()
                            .outline()
                            .label("Export memory…")
                            .on_click(export),
                    )
                    .child(
                        Button::new("platinum-archive-choose")
                            .small()
                            .outline()
                            .label("Restore from a file…")
                            .on_click(choose),
                    )
                    .when(self.archive.is_some() && archive.staged.is_none(), |row| {
                        row.child(
                            Button::new("platinum-archive-recheck")
                                .small()
                                .outline()
                                .label("Check the file again")
                                .on_click(recheck),
                        )
                    }),
            )
            .when_some(archive.summary, |el, text| {
                el.child(card("platinum-archive-summary", cx).child(div().text_xs().child(text)))
            })
            .when_some(archive.staged, |el, staged| {
                let preview = staged.preview;
                let collisions = |resolution: &str| {
                    preview
                        .collisions
                        .iter()
                        .filter(|c| c.resolution == resolution)
                        .count()
                };
                let (newer, deleted, history) = (
                    collisions("keep_newer_local"),
                    collisions("keep_deletion"),
                    collisions("import_history_only"),
                );
                let answers: Vec<String> = preview
                    .accounts
                    .iter()
                    .flat_map(earlier_answer_lines)
                    .collect();
                el.child(
                    card("platinum-archive-preview", cx)
                        .child(div().text_xs().font_semibold().child(staged.file_name))
                        .children(preview.accounts.iter().map(|account| {
                            let counts = archive_counts(&account.counts);
                            div()
                                .text_xs()
                                .child(format!("{} becomes yours: {counts}", account.label))
                        }))
                        .children((!answers.is_empty()).then(|| {
                            v_flex()
                                .id("platinum-archive-answers")
                                .test_support()
                                .gap_1()
                                .children(answers.into_iter().map(|line| muted(line, cx)))
                        }))
                        .child(muted(kept_line(newer, deleted, history), cx))
                        .child(muted(integrity_line(preview.valid_integrity), cx))
                        .children((preview.origin_verified == Some(false)).then(|| {
                            // Apart from the rest: it is the one thing to weigh.
                            v_flex()
                                .id("platinum-archive-origin")
                                .test_support()
                                .mt_2()
                                .pt_2()
                                .border_t_1()
                                .border_color(cx.theme().warning)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .child("Theorem cannot check who made this file."),
                                )
                        }))
                        .when(preview.valid_integrity, |el| {
                            el.child(h_flex().child(confirm_button(
                                "platinum-archive-restore",
                                "Restore…",
                                &self.controller,
                                Confirmation {
                                    about: None,
                                    title: "Restore this archive into your memory?".into(),
                                    detail: restore_detail(&preview.accounts),
                                    choices: vec![("Restore".into(), MemoryAction::Restore)],
                                },
                            )))
                        }),
                )
            })
    }

    fn models_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let memory = &self.controller.read(cx).memory;
        let settings = memory.settings.clone();
        let known = settings.is_some();
        let disabled = settings
            .as_ref()
            .is_some_and(|s| s.generative_models_disabled);
        let pending = settings.map(|s| s.pending_analyses).unwrap_or_default();
        let controller = self.controller.clone();
        v_flex()
            .w_full()
            .gap_1()
            .child(
                Switch::new("platinum-models-switch")
                    .checked(known && !disabled)
                    .disabled(!known)
                    .label("Use generative models")
                    .on_click(move |on, _, cx| {
                        let disabled = !*on;
                        controller.update(cx, |ctrl, cx| {
                            ctrl.run_memory(MemoryAction::SaveModels { disabled }, cx);
                        });
                    }),
            )
            .child(muted(
                if disabled {
                    "Off: nothing is sent to a model. Records, search, history and archives still work."
                } else if known {
                    "On."
                } else {
                    "Not read from Theorem yet."
                },
                cx,
            ))
            .children(pending.iter().map(|item| {
                muted(
                    format!("Waiting: {} (since {})", item.label, day(&item.waiting_since)),
                    cx,
                )
            }))
    }
}

/// What the person can leave out: each flagged item with why, then the other samples.
/// An item's own summary names it; its id is never shown when a summary exists.
fn preview_items(preview: &SourcePreviewResponse) -> Vec<(String, String)> {
    let summary = |item: &str| {
        preview
            .samples
            .iter()
            .find(|sample| sample.native_id == item)
            .map(|sample| sample.summary.clone())
    };
    let flagged = preview.mixed_content_warnings.iter().map(|warning| {
        let what = summary(&warning.item_ref).map_or_else(
            || warning.reason.clone(),
            |summary| format!("{summary} ({})", warning.reason),
        );
        (warning.item_ref.clone(), what)
    });
    let rest = preview
        .samples
        .iter()
        .filter(|sample| {
            !preview
                .mixed_content_warnings
                .iter()
                .any(|warning| warning.item_ref == sample.native_id)
        })
        .map(|sample| (sample.native_id.clone(), sample.summary.clone()));
    flagged.chain(rest).collect()
}

/// Let the person choose the folders an adapter reads.
fn pick_roots(controller: &Entity<DesktopController>, adapter: String, cx: &mut App) {
    let export = adapter == CHAT_EXPORT;
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: export,
        directories: !export,
        multiple: true,
        prompt: None,
    });
    let controller = controller.clone();
    cx.spawn(async move |cx| {
        let outcome = chosen.await;
        controller.update(cx, |ctrl, cx| match outcome {
            Ok(Ok(Some(paths))) => ctrl.edit_setup(
                |setup| {
                    // Choosing a file again sends it again: it may have changed.
                    setup
                        .uploads
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .retain(|sent, _| !paths.contains(sent));
                    if let Some(chosen) = setup.chosen.get_mut(&adapter) {
                        chosen.roots = paths;
                        chosen.preview = None;
                    }
                },
                cx,
            ),
            Ok(Err(err)) => {
                ctrl.last_error = Some(format!("The folder dialog could not open ({err})."));
                cx.notify();
            }
            _ => {}
        });
    })
    .detach();
}

impl Render for MemorySourcesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_once(cx);
        let ctrl = self.controller.read(cx);
        let root = v_flex()
            .id("platinum-sources")
            .test_support()
            .w_full()
            .gap_3();
        if ctrl.incognito.is_active() {
            return root.child(muted("Memory is off in Incognito.", cx));
        }
        let setup = ctrl.memory.setup.clone();
        let choice = ctrl.onboarding.record().starting_choice;
        let sources: Vec<SourceConnectionSummary> =
            ctrl.memory.sources.all_sources().cloned().collect();
        let reviews = ctrl.memory.reviews.clone();
        let filtered = ctrl.memory.review_source.is_some();
        let notices = memory_notices(&self.controller, cx);

        let root = root.children(notices);
        if self.placement == MemoryPlacement::Onboarding {
            return root
                .child(div().text_sm().font_semibold().child("Bring your history"))
                .child(self.choices(cx))
                .when_some(setup, |el, setup| el.child(self.setup(&setup, cx)))
                .when(!sources.is_empty(), |el| {
                    el.child(muted(
                        format!("{} connected. See Sources in Settings.", sources.len()),
                        cx,
                    ))
                });
        }

        let add = self.controller.clone();
        let all = self.controller.clone();
        root.child(
            v_flex()
                .w_full()
                .gap_2()
                .child(match setup {
                    Some(setup) => self.setup(&setup, cx).into_any_element(),
                    None => h_flex()
                        .child(
                            Button::new("platinum-sources-add")
                                .small()
                                .primary()
                                .label("Add source")
                                .on_click(move |_, _, cx| {
                                    add.update(cx, |ctrl, cx| {
                                        let preset = match choice {
                                            Some(IntakeStartingChoice::FullHistory) => {
                                                IntakeStartingChoice::FullHistory
                                            }
                                            _ => IntakeStartingChoice::CodingHistory,
                                        };
                                        ctrl.begin_setup(preset, None, cx);
                                    });
                                }),
                        )
                        .into_any_element(),
                })
                .when(sources.is_empty(), |el| {
                    el.child(muted("No sources connected yet.", cx))
                })
                .children(
                    sources
                        .iter()
                        .map(|source| self.source_row(source, cx))
                        .collect::<Vec<_>>(),
                ),
        )
        .child(
            v_flex()
                .id("platinum-sources-reviews")
                .test_support()
                .w_full()
                .gap_1()
                .child(div().text_sm().font_semibold().child("Questions for you"))
                .when(filtered, |el| {
                    el.child(
                        h_flex().child(
                            Button::new("platinum-review-all")
                                .small()
                                .outline()
                                .label("Show questions from every source")
                                .on_click(move |_, _, cx| {
                                    all.update(cx, |ctrl, cx| {
                                        ctrl.memory.review_source = None;
                                        ctrl.run_memory(MemoryAction::LoadReviews, cx);
                                    });
                                }),
                        ),
                    )
                })
                .when(reviews.is_empty(), |el| {
                    el.child(muted("Nothing to answer right now.", cx))
                })
                .children(
                    reviews
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| self.review_row(ix, item, cx))
                        .collect::<Vec<_>>(),
                ),
        )
        .child(self.archive_section(cx))
        .child(self.models_section(cx))
    }
}

fn explanation_lines(view: &BeliefAssessmentView, cx: &App) -> Vec<AnyElement> {
    let premises = view.justifications.iter().flat_map(|j| j.premises.iter());
    let mut out = vec![
        div().text_xs().child(conclusion(view)).into_any_element(),
        muted(
            format!(
                "{}{} · last changed {}",
                counted(view.strength.independent_sources, "independent source"),
                match view.strength.counterexamples {
                    0 => String::new(),
                    against => format!(" · {}", counted(against, "counterexample")),
                },
                day(&view.dates.last_changed_at)
            ),
            cx,
        )
        .into_any_element(),
    ];
    out.extend(premises.map(|premise| {
        muted(
            format!(
                "“{}” — {}{}",
                premise.quote.as_deref().unwrap_or("(not quotable)"),
                premise.speaker,
                premise
                    .occurred_at
                    .as_deref()
                    .map(|at| format!(", {}", day(at)))
                    .unwrap_or_default()
            ),
            cx,
        )
        .into_any_element()
    }));
    out.extend(
        view.contradictions
            .iter()
            .map(|c| muted(format!("Against: {}", c.summary), cx).into_any_element()),
    );
    if !view.uses.is_empty() {
        out.push(
            v_flex()
                .id("platinum-belief-used-in")
                .test_support()
                .mt_1()
                .gap_1()
                .child(div().text_xs().font_semibold().child("Used in"))
                .children(view.uses.iter().enumerate().map(|(ix, usage)| {
                    div()
                        .id(SharedString::from(format!("platinum-belief-use-{ix}")))
                        .test_support()
                        .child(muted(used_in_line(usage), cx))
                }))
                .into_any_element(),
        );
    }
    out
}

fn use_kind_label(target_kind: &str) -> String {
    match target_kind {
        "draft" => "Draft".to_string(),
        "response" => "Reply".to_string(),
        "proposal" => "Proposal".to_string(),
        "recommendation" => "Recommendation".to_string(),
        "summary" => "Summary".to_string(),
        other => sentence(other),
    }
}

fn used_in_line(usage: &BeliefUseView) -> String {
    let kind = use_kind_label(&usage.target_kind);
    let when = day(&usage.used_at);
    let stale = if usage.stale {
        " · Used an earlier version"
    } else {
        ""
    };
    let summary = usage.summary.trim();
    match (summary.is_empty(), when.is_empty()) {
        (false, false) => format!("{kind}: {summary}{stale} · {when}"),
        (false, true) => format!("{kind}: {summary}{stale}"),
        (true, false) => format!("{kind}{stale} · {when}"),
        (true, true) => format!("{kind}{stale}"),
    }
}

fn discovery_lines(question: &str, found: &DiscoveryQueryResponse, cx: &App) -> Option<AnyElement> {
    let question = question.to_string();
    Some(
        v_flex()
            .gap_1()
            .child(div().text_xs().font_semibold().child(question))
            .child(div().text_xs().child(found.answer.clone()))
            .children(
                found
                    .citations
                    .iter()
                    .map(|citation| muted(format!("From: “{}”", citation.quote), cx)),
            )
            .children(
                found
                    .counterexamples
                    .iter()
                    .map(|text| muted(format!("Against: {text}"), cx)),
            )
            .children(
                found
                    .missing_contexts
                    .iter()
                    .map(|text| muted(format!("Not covered: {text}"), cx)),
            )
            .into_any_element(),
    )
}

/// The comparison: what it lost, what it kept, and each change that can be taken.
fn fork_lines(
    fork: &ActiveFork,
    controller: &Entity<DesktopController>,
    close: &mut Option<Button>,
    cx: &App,
) -> Option<AnyElement> {
    let mut panel = v_flex()
        .gap_1()
        .child(div().text_xs().font_semibold().child(format!(
            "{}{}",
            fork.label,
            if fork.isolation_mode == "strict" {
                ""
            } else {
                " (limited)"
            }
        )));
    if let Some(comparison) = &fork.comparison {
        panel = panel
            .child(muted(
                comparison_summary(
                    comparison.retained_independent_support.len(),
                    comparison.lost_all_support.len(),
                    comparison.unresolved.len(),
                    comparison.stable_count,
                ),
                cx,
            ))
            .child(muted(comparison.disclaimer.clone(), cx))
            .children(named("Lost all support", &comparison.lost_all_support, cx))
            .children(named("Unresolved", &comparison.unresolved, cx))
            .children(
                fork.changes()
                    .enumerate()
                    .map(|(ix, view)| change_row(ix, fork, view, controller, cx)),
            )
            .children(fork.changes().next().is_some().then(|| {
                h_flex()
                    .gap_2()
                    .child(keep_button(fork, controller))
                    .children(close.take())
            }));
    }
    Some(panel.into_any_element())
}

/// The conclusions in one part of a comparison, by what they say.
fn named(part: &str, views: &[BeliefAssessmentView], cx: &App) -> Option<gpui_kit::Div> {
    let said: Vec<String> = views.iter().map(conclusion).collect();
    (!said.is_empty()).then(|| muted(format!("{part}: {}", said.join("; ")), cx))
}

/// One change that can be kept: what it would write, what is there now, and
/// what became of it.
fn change_row(
    ix: usize,
    fork: &ActiveFork,
    view: &BeliefAssessmentView,
    controller: &Entity<DesktopController>,
    cx: &App,
) -> gpui_kit::Div {
    let issue = view.issue_key.clone();
    let now = fork.now.get(&issue).map_or_else(
        || "Nothing is recorded now".to_string(),
        |held| format!("Now “{held}”"),
    );
    let row = v_flex().gap_1();
    if fork.kept.contains(&issue) {
        return row.child(
            v_flex()
                .id(SharedString::from(format!("platinum-fork-kept-{ix}")))
                .test_support()
                .child(muted(format!("Kept. {}", conclusion(view)), cx)),
        );
    }
    let toggle = controller.clone();
    let toggled = issue.clone();
    row.child(
        Checkbox::new(SharedString::from(format!("platinum-fork-keep-{ix}")))
            .checked(fork.selected.contains(&issue))
            .label(format!("Keep {}", conclusion(view)))
            .on_click(move |keep, _, cx| {
                let keep = *keep;
                toggle.update(cx, |ctrl, cx| ctrl.choose_change(&toggled, keep, cx));
            }),
    )
    .child(muted(now, cx))
    .children(fork.conflicts.get(&issue).map(|held| {
        v_flex()
            .id(SharedString::from(format!("platinum-fork-conflict-{ix}")))
            .test_support()
            .child(muted(
                format!(
                    "Not kept. The comparison says “{}”; the record now says “{held}”.",
                    view.display_value
                ),
                cx,
            ))
    }))
}

/// Writes the ticked changes, after listing what each would write.
fn keep_button(fork: &ActiveFork, controller: &Entity<DesktopController>) -> Button {
    let chosen: Vec<&BeliefAssessmentView> = fork
        .changes()
        .filter(|view| fork.selected.contains(&view.issue_key))
        .collect();
    let confirmation = Confirmation {
        about: None,
        title: "Keep these in your memory?".into(),
        detail: chosen
            .iter()
            .map(|view| conclusion(view))
            .collect::<Vec<_>>()
            .join("; "),
        choices: vec![(
            "Keep".into(),
            MemoryAction::ApplyFromFork {
                issue_keys: chosen.iter().map(|view| view.issue_key.clone()).collect(),
            },
        )],
    };
    confirm_button(
        "platinum-fork-apply",
        "Keep selected…",
        controller,
        confirmation,
    )
    .disabled(chosen.is_empty())
}

/// What the conversation is asking memory about, shown beside it.
pub fn memory_panel(controller: &Entity<DesktopController>, cx: &App) -> Option<AnyElement> {
    let memory = &controller.read(cx).memory;
    if memory.explanation.is_none()
        && memory.discovery.is_none()
        && memory.fork.is_none()
        && memory.failure.is_none()
        && memory
            .confirmation
            .as_ref()
            .is_none_or(|c| c.about.is_some())
    {
        return None;
    }
    let mut close = Some(close_button(controller));
    let mut panel = v_flex()
        .id("platinum-belief-inspector")
        .test_support()
        .w_full()
        .my_2()
        .p_2()
        .gap_1()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .children(memory_notices(controller, cx));
    if let Some(view) = &memory.explanation {
        let decision = |action: &str| Decision {
            issue_key: view.issue_key.clone(),
            action: action.to_string(),
            expected_revision: view.revision,
            new_value: None,
            effective_from: None,
            asked: Default::default(),
        };
        panel = panel.children(explanation_lines(view, cx)).child(
            h_flex()
                .gap_2()
                .children(["always_wrong", "stop_using", "forget"].map(|action| {
                    let label = answer_label(action, false);
                    confirm_button(
                        format!("platinum-belief-{action}"),
                        format!("{label}…"),
                        controller,
                        Confirmation {
                            about: None,
                            title: format!("{label}: {}", view.display_value),
                            detail: answer_warning(action).unwrap_or_default().to_string(),
                            choices: vec![(
                                label.to_string(),
                                MemoryAction::Decide(decision(action)),
                            )],
                        },
                    )
                }))
                .children(close.take()),
        );
    }
    if let Some((question, found)) = &memory.discovery {
        panel = panel.children(discovery_lines(question, found, cx));
    }
    if let Some(fork) = &memory.fork {
        panel = panel.children(fork_lines(fork, controller, &mut close, cx));
    }
    Some(
        panel
            .children(close.map(|close| h_flex().child(close)))
            .into_any_element(),
    )
}

/// Puts away what was asked about beside the chat.
fn close_button(controller: &Entity<DesktopController>) -> Button {
    let controller = controller.clone();
    Button::new("platinum-belief-inspector-close")
        .small()
        .outline()
        .label("Close")
        .on_click(move |_, _, cx| {
            controller.update(cx, |ctrl, cx| {
                ctrl.memory.explanation = None;
                ctrl.memory.discovery = None;
                ctrl.memory.failure = None;
                ctrl.memory.confirmation = None;
                cx.notify();
            });
        })
}

#[cfg(test)]
mod tests {
    use super::{
        answer_warning, archive_counts, comparison_summary, conclusion, coverage_line,
        earlier_answer_lines, integrity_line, kept_line, source_line, source_title, unjudged_line,
        used_in_line,
    };
    use platinum_theorem::memory::{
        ArchiveAccount, BeliefAssessmentView, BeliefUseView, MixedContentCheck,
    };

    #[test]
    fn an_archive_lists_only_what_it_holds_in_words() {
        let counts = [("claims", 0), ("source_revisions", 4), ("spans", 1)]
            .map(|(what, n)| (what.to_string(), n))
            .into();
        assert_eq!(archive_counts(&counts), "4 imported items, 1 quote");
        assert_eq!(archive_counts(&Default::default()), "nothing");
        let newer = [("new_kind".to_string(), 2)].into();
        assert_eq!(archive_counts(&newer), "2 other records");
    }

    #[test]
    fn a_restore_names_only_what_it_would_leave_as_it_is() {
        assert_eq!(
            kept_line(1, 0, 0),
            "Kept as they are: 1 newer edit. No permissions are restored."
        );
        assert_eq!(kept_line(0, 0, 0), "No permissions are restored.");
        assert_eq!(
            kept_line(1, 2, 3),
            "Kept as they are: 1 newer edit, 2 deletions. History only: 3 items. \
             No permissions are restored."
        );
    }

    #[test]
    fn a_placeholder_account_is_not_part_of_a_source_s_name() {
        assert_eq!(
            source_title("claude-code", "default:claude-code"),
            "Claude Code"
        );
        assert_eq!(source_title("claude-code", ""), "Claude Code");
        assert_eq!(source_title("claude-code", "   "), "Claude Code");
        assert_eq!(
            source_title("codex", "me@example.com"),
            "Codex · me@example.com"
        );
    }

    #[test]
    fn every_answer_that_removes_something_says_what_it_does() {
        for action in ["forget", "always_wrong", "stop_using"] {
            assert!(answer_warning(action).is_some(), "{action}");
        }
        assert_eq!(answer_warning("confirm"), None);
    }

    #[test]
    fn a_comparison_is_told_in_sentences_without_its_zeros() {
        assert_eq!(
            comparison_summary(1, 0, 0, 1),
            "1 conclusion still stands on other evidence. 1 is unchanged."
        );
        assert_eq!(
            comparison_summary(0, 2, 1, 3),
            "2 conclusions no longer have any support. 1 is unresolved. 3 are unchanged."
        );
        assert_eq!(
            comparison_summary(0, 0, 0, 4),
            "4 conclusions are unchanged."
        );
        assert_eq!(comparison_summary(0, 0, 0, 0), "Nothing to compare.");
    }

    #[test]
    fn a_check_that_could_not_run_is_told_in_the_owners_words() {
        let check: MixedContentCheck = serde_json::from_value(serde_json::json!({
            "looked": true, "judged": 0, "notJudged": 3,
            "couldNotCheck": "The model on this computer did not answer."
        }))
        .expect("check");
        assert_eq!(
            unjudged_line(&check).as_deref(),
            Some("The model on this computer did not answer.")
        );
    }

    #[test]
    fn a_conclusion_uses_the_owners_label_when_there_is_one() {
        let mut view: BeliefAssessmentView = serde_json::from_value(belief_json()).expect("view");
        assert_eq!(conclusion(&view), "Language pref: C++");
        view.predicate_label = Some("Preferred language".into());
        assert_eq!(conclusion(&view), "Preferred language: C++");
    }

    #[test]
    fn earlier_answers_are_counted_in_words_and_absent_fields_say_nothing() {
        let account = |extra: serde_json::Value| -> ArchiveAccount {
            let mut account = serde_json::json!({"id": "a", "label": "Avery", "counts": {}});
            account
                .as_object_mut()
                .expect("object")
                .extend(extra.as_object().expect("extra").clone());
            serde_json::from_value(account).expect("account")
        };
        assert!(earlier_answer_lines(&account(serde_json::json!({}))).is_empty());
        let answers = serde_json::json!({
            "willApply": [
                {"kind": "confirm", "count": 12}, {"kind": "edit", "count": 3},
                {"kind": "stop_using", "count": 2}, {"kind": "new_kind", "count": 1},
                {"kind": "newer_kind", "count": 1}
            ],
            "historyOnly": 4, "grantsIgnored": 1
        });
        assert_eq!(
            earlier_answer_lines(&account(
                serde_json::json!({"own": true, "earlierAnswers": answers})
            )),
            [
                "Earlier answers that will apply: 12 confirmed, 3 corrected, 2 never to use, \
                 2 other answers.",
                "4 answers kept as history, because you have already answered here.",
            ]
        );
        assert_eq!(
            earlier_answer_lines(&account(
                serde_json::json!({"own": false, "earlierAnswers": answers})
            ))[0],
            "If you restore this, you are saying the account is yours. Then these answers \
             given there apply here too: 12 confirmed, 3 corrected, 2 never to use, \
             2 other answers."
        );
        let one_kind = |count: u64| {
            earlier_answer_lines(&account(
                serde_json::json!({"own": false, "earlierAnswers": {
                "willApply": [{"kind": "confirm", "count": count}], "historyOnly": 0}}),
            ))
        };
        assert_eq!(
            one_kind(2),
            [
                "If you restore this, you are saying the account is yours. Then 2 answers you \
              confirmed there apply here too."
            ]
        );
        assert_eq!(
            one_kind(1),
            [
                "If you restore this, you are saying the account is yours. Then 1 answer you \
              confirmed there applies here too."
            ]
        );
    }

    #[test]
    fn a_source_line_keeps_where_it_runs_and_when_it_was_last_checked() {
        assert_eq!(
            source_line("This computer", Some("2026-12-27T10:00:00Z")),
            ("This computer · last checked 2026-12-27".to_string())
        );
        assert_eq!(
            coverage_line("2026-01-02 to 2026-03-04", None),
            "Covers 2026-01-02 to 2026-03-04 · next check not scheduled"
        );
    }

    #[test]
    fn a_checked_file_says_nothing_in_it_has_been_damaged() {
        assert_eq!(
            integrity_line(true),
            "Nothing in this file has been damaged."
        );
        assert!(integrity_line(false).contains("cannot be restored"));
    }

    #[test]
    fn used_in_line_formats_kind_summary_date_and_staleness() {
        let draft = BeliefUseView {
            use_id: "u1".into(),
            target_kind: "draft".into(),
            target_id: "d1".into(),
            used_at: "2026-11-26T15:00:00Z".into(),
            revision_used: 1,
            stale: true,
            summary: "Follow-up to Noor".into(),
        };
        assert_eq!(
            used_in_line(&draft),
            "Draft: Follow-up to Noor · Used an earlier version · 2026-11-26"
        );
        let reply = BeliefUseView {
            use_id: "u2".into(),
            target_kind: "response".into(),
            target_id: "r1".into(),
            used_at: "2026-11-27T12:00:00Z".into(),
            revision_used: 2,
            stale: false,
            summary: "Workshop scheduling answer".into(),
        };
        assert_eq!(
            used_in_line(&reply),
            "Reply: Workshop scheduling answer · 2026-11-27"
        );
        let custom = BeliefUseView {
            use_id: "u3".into(),
            target_kind: "briefing_note".into(),
            target_id: "n1".into(),
            used_at: String::new(),
            revision_used: 2,
            stale: false,
            summary: String::new(),
        };
        assert_eq!(used_in_line(&custom), "Briefing note");
    }

    fn belief_json() -> serde_json::Value {
        serde_json::json!({
            "issueKey": "k", "assessmentId": "a1", "claimId": "c1", "revision": 1,
            "holder": "me", "subjectId": "me",
            "predicate": "language_pref", "value": "C++", "displayValue": "C++",
            "scope": "any", "branch": "main", "epistemicBadge": "observed",
            "dates": {"firstSeenAt": "2026-11-01", "lastChangedAt": "2026-11-01"},
            "strength": {"independentSources": 1, "counterexamples": 0, "level": "some",
                "summary": "seen once"}
        })
    }
}
