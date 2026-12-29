//! Native views of capability-gated run operations. Evidence actions never
//! substitute live reads, acquisition, or synthesis for missing retained data.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _,
    Styled, Subscription, Window, div, prelude::FluentBuilder as _,
};
use platinum_theorem::rustyweb::{
    AnswerStatus, EvidenceStatus, ExplainTarget, ExplanationReason, ReplayAction, ReplayResult,
    RevisionChange, SearchOperations, SearchRun, VerifiedExcerpt, safe_web_url,
};

use super::{Inspector, OperationResult, Results, SearchView};

#[derive(Clone, Copy)]
enum InputPurpose {
    Explain,
    Rerank,
}

pub(super) struct RunInput {
    field: Entity<InputState>,
    purpose: InputPurpose,
    _enter: Subscription,
}

impl InputPurpose {
    fn title(self) -> &'static str {
        match self {
            Self::Explain => "Why is a source missing?",
            Self::Rerank => "Prefer a domain",
        }
    }

    fn operation(self) -> &'static str {
        match self {
            Self::Explain => "explain",
            Self::Rerank => "rerank",
        }
    }

    fn intent(self, text: &str) -> Option<ReplayAction> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let locator = safe_web_url(text);
        Some(match self {
            Self::Explain => ReplayAction::Explain(if locator.is_some() {
                ExplainTarget::Url(text.to_owned())
            } else {
                ExplainTarget::Domain(text.to_owned())
            }),
            Self::Rerank => ReplayAction::PreferDomain(
                locator
                    .as_ref()
                    .and_then(|url| url.host_str())
                    .unwrap_or(text)
                    .to_owned(),
            ),
        })
    }
}

impl SearchView {
    fn replay(&mut self, intent: ReplayAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(results) = &self.results else { return };
        if !results.operations.supports(intent.operation()) || self.job.is_some() {
            return;
        }
        let Some(binding) = self.binding.clone() else {
            return;
        };
        let Some(client) = self.controller.read(cx).search_client(&binding) else {
            return;
        };
        let run_id = results.run.run_id.clone();
        let identity = binding.identity.clone();
        self.error = None;
        if matches!(
            intent,
            ReplayAction::Answer | ReplayAction::Explain(_) | ReplayAction::Verify(_)
        ) {
            self.open_projection(Inspector::PendingProjection, window, cx);
        } else if self.inspector.is_some() {
            self.close_inspector(window, cx);
        }
        self.start_job(
            binding,
            async move {
                Ok(OperationResult::Replay(
                    client.rustyweb_replay(&identity, &run_id, &intent).await?,
                ))
            },
            None,
            cx,
        );
    }

    fn evidence_map(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(results) = &self.results else { return };
        if !results.operations.supports_inspect() || self.job.is_some() {
            return;
        }
        let Some(binding) = self.binding.clone() else {
            return;
        };
        let Some(client) = self.controller.read(cx).search_client(&binding) else {
            return;
        };
        let run_id = results.run.run_id.clone();
        let identity = binding.identity.clone();
        self.open_projection(Inspector::PendingProjection, window, cx);
        self.start_job(
            binding,
            async move {
                Ok(OperationResult::Map(
                    client.rustyweb_inspect(&identity, &run_id).await?,
                ))
            },
            None,
            cx,
        );
    }

    pub(super) fn open_projection(
        &mut self,
        inspector: Inspector,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.is_none() {
            self.return_focus = window.focused(cx);
        }
        self.inspector = Some(inspector);
        self.inspector_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_tools(&self, results: &Results, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let operations = results.operations.clone();
        let busy = self.job.is_some();
        let inspect_view = view.clone();
        let map_view = view.clone();
        Button::new("rustyweb-tools")
            .small()
            .ghost()
            .label("Views & tools")
            .dropdown_menu(move |menu, _, _| {
                let inspect_view = inspect_view.clone();
                let map_view = map_view.clone();
                menu.item(
                    PopupMenuItem::new(if operations.supports_inspect() {
                        "Run details"
                    } else {
                        "Run details unavailable"
                    })
                    .disabled(busy || !operations.supports_inspect())
                    .on_click(move |_, window, cx| {
                        inspect_view.update(cx, |this, cx| this.inspect(None, window, cx))
                    }),
                )
                .item(Self::replay_item(
                    "Answer evidence",
                    ReplayAction::Answer,
                    &operations,
                    busy,
                    &view,
                ))
                .item(
                    PopupMenuItem::new(if operations.supports_inspect() {
                        "Canvas · evidence map"
                    } else {
                        "Evidence map unavailable"
                    })
                    .disabled(busy || !operations.supports_inspect())
                    .on_click(move |_, window, cx| {
                        map_view.update(cx, |this, cx| this.evidence_map(window, cx))
                    }),
                )
                .separator()
                .item(Self::run_input_item(
                    InputPurpose::Explain,
                    &operations,
                    busy,
                    &view,
                ))
                .item(Self::run_input_item(
                    InputPurpose::Rerank,
                    &operations,
                    busy,
                    &view,
                ))
                .item(Self::replay_item(
                    "Compare with My Web off",
                    ReplayAction::CompareWithoutMyWeb,
                    &operations,
                    busy,
                    &view,
                ))
                .item(Self::replay_item(
                    "Refresh this run",
                    ReplayAction::Refresh,
                    &operations,
                    busy,
                    &view,
                ))
                .item(PopupMenuItem::new("Teaching unavailable").disabled(true))
            })
    }

    pub(super) fn replay_item(
        title: &'static str,
        intent: ReplayAction,
        operations: &SearchOperations,
        busy: bool,
        view: &Entity<Self>,
    ) -> PopupMenuItem {
        let capable = operations.supports(intent.operation());
        let label = if capable {
            title.to_owned()
        } else {
            format!("{title} · unavailable")
        };
        let view = view.clone();
        PopupMenuItem::new(label)
            .disabled(!capable || busy)
            .on_click(move |_, window, cx| {
                view.update(cx, |this, cx| this.replay(intent.clone(), window, cx));
            })
    }

    fn run_input_item(
        purpose: InputPurpose,
        operations: &SearchOperations,
        busy: bool,
        view: &Entity<Self>,
    ) -> PopupMenuItem {
        let capable = operations.supports(purpose.operation());
        let label = if capable {
            purpose.title().to_owned()
        } else {
            format!("{} · unavailable", purpose.title())
        };
        let view = view.clone();
        PopupMenuItem::new(label)
            .disabled(!capable || busy)
            .on_click(move |_, window, cx| {
                view.update(cx, |this, cx| {
                    let field = cx.new(|cx| InputState::new(window, cx).placeholder("example.org"));
                    let enter =
                        cx.subscribe_in(&field, window, move |view, input, event, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. })
                                && let Some(intent) = purpose.intent(&input.read(cx).value())
                            {
                                view.replay(intent, window, cx);
                            }
                        });
                    this.open_projection(
                        Inspector::Input(RunInput {
                            field: field.clone(),
                            purpose,
                            _enter: enter,
                        }),
                        window,
                        cx,
                    );
                    field.read(cx).focus_handle(cx).focus(window, cx);
                });
            })
    }

    pub(super) fn render_run_input(&self, input: &RunInput, cx: &mut Context<Self>) -> AnyElement {
        let field = input.field.clone();
        let purpose = input.purpose;
        v_flex()
            .gap_2()
            .child(div().text_sm().font_medium().child(purpose.title()))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(Input::new(&input.field).aria_label("Source domain or URL")),
                    )
                    .child(
                        Button::new("rustyweb-submit-run-input")
                            .primary()
                            .label(match purpose {
                                InputPurpose::Explain => "Check",
                                InputPurpose::Rerank => "Rerank",
                            })
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if let Some(intent) = purpose.intent(&field.read(cx).value()) {
                                    view.replay(intent, window, cx);
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_projection(&self, reply: &ReplayResult, cx: &Context<Self>) -> AnyElement {
        match reply {
            ReplayResult::Answer(answer) => {
                let status = match answer.status {
                    AnswerStatus::ModelsOff => {
                        "Models are off. Verified excerpts are available below."
                    }
                    AnswerStatus::ModelsUnavailable => "This host cannot generate an answer.",
                    AnswerStatus::InsufficientEvidence => {
                        "This run has too little verified evidence for an answer."
                    }
                };
                v_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().font_medium().child("Answer evidence"))
                    .child(status)
                    .child(format!(
                        "{} of {} required excerpts",
                        answer.excerpts.len(),
                        answer.required_spans
                    ))
                    .children(answer.excerpts.iter().map(excerpt_view))
                    .into_any_element()
            }
            ReplayResult::Evidence(evidence) => {
                let content = match &evidence.evidence {
                    EvidenceStatus::Verified {
                        original,
                        current_page,
                        current_change,
                    } => {
                        let change = match current_change {
                            Some(RevisionChange::SameRetainedRevision) => {
                                "Latest saved revision matches this snapshot."
                            }
                            Some(RevisionChange::DifferentRetainedRevision) => {
                                "A newer or different saved revision exists."
                            }
                            _ => "Current page changes are unknown.",
                        };
                        v_flex()
                            .gap_2()
                            .child(excerpt_view(original))
                            .child(change)
                            .children(current_page_button(current_page.as_deref()))
                            .into_any_element()
                    }
                    EvidenceStatus::UnverifiedLead { hit, current_page } => v_flex()
                        .gap_2()
                        .child("This result has no verified original snapshot.")
                        .child(hit.snippet.clone())
                        .children(current_page_button(current_page.as_deref()))
                        .into_any_element(),
                    EvidenceStatus::EvidenceUnavailable => div()
                        .child("Original evidence is unavailable under current access.")
                        .into_any_element(),
                };
                v_flex()
                    .text_sm()
                    .gap_2()
                    .child(div().font_medium().child("Original evidence"))
                    .child(content)
                    .into_any_element()
            }
            ReplayResult::Explanation(explanation) => {
                let sentence = match explanation.reason {
                    ExplanationReason::Displayed => "The source was in the original result window.",
                    ExplanationReason::BelowDisplayCutoff => {
                        "The source was in the recorded pool below the display limit."
                    }
                    ExplanationReason::NoObservation | ExplanationReason::Unknown => {
                        "The recorded search has no observation for this source."
                    }
                };
                v_flex()
                    .text_sm()
                    .gap_2()
                    .child(div().font_medium().child("Source explanation"))
                    .child(sentence)
                    .when_some(explanation.position, |panel, position| {
                        panel.child(format!("Recorded position {position}"))
                    })
                    .into_any_element()
            }
            _ => div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("This view has no details.")
                .into_any_element(),
        }
    }

    pub(super) fn render_evidence_map(
        &self,
        run: &SearchRun,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = self
            .results
            .as_ref()
            .map(|results| results.query.text().to_owned());
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_2()
            .text_sm()
            .child(div().font_medium().child("Evidence map"))
            .when_some(query, |panel, query| {
                panel.child(div().text_color(muted).child(query))
            })
            .children(run.hits.iter().map(|hit| {
                let key = hit.resource_key.clone();
                let relationships = run
                    .receipt
                    .graph_derivations
                    .iter()
                    .filter(|path| path.resource_id == key)
                    .map(|path| path.relationships.join(" → "))
                    .collect::<Vec<_>>();
                v_flex()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .child(
                        Button::new(format!("rustyweb-map-{key}"))
                            .small()
                            .link()
                            .label(if hit.title.is_empty() {
                                hit.kind().label().to_owned()
                            } else {
                                hit.title.clone()
                            })
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.inspect(Some(key.clone()), window, cx)
                            })),
                    )
                    .child(div().text_color(muted).child(hit.lane.label()))
                    .children(
                        relationships
                            .into_iter()
                            .map(|path| div().text_color(muted).child(path)),
                    )
            }))
            .into_any_element()
    }
}

fn excerpt_view(excerpt: &VerifiedExcerpt) -> impl IntoElement + use<> {
    v_flex()
        .gap_1()
        .py_2()
        .child(excerpt.excerpt.clone())
        .child(div().text_xs().child(format!(
            "Snapshot {} · bytes {}–{}",
            excerpt.snapshot_id, excerpt.span.byte_start, excerpt.span.byte_end
        )))
}

fn current_page_button(locator: Option<&str>) -> Option<Button> {
    let url = safe_web_url(locator?)?;
    Some(
        Button::new("rustyweb-current-page")
            .small()
            .link()
            .label("Open current page")
            .on_click(move |_, _, cx| cx.open_url(url.as_str())),
    )
}
