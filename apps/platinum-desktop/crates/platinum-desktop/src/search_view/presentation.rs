use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    Role, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, rems,
};
use platinum_theorem::rustyweb::{
    HostSearchScope, SearchCoverage, SearchError, SearchHit, SearchReason, SearchRun,
};

use super::{Facet, Inspector, PAGE_SIZE, Results, Scope, SearchView};

impl Render for SearchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let text = self.input.read(cx).value();
        let unavailable = self.scope == Scope::Device || self.binding.is_none();
        let content = match &self.inspector {
            None => self.render_results(cx).into_any_element(),
            Some(inspector) => self.render_inspector(inspector, cx).into_any_element(),
        };

        v_flex()
            .id("rustyweb-search")
            .size_full()
            .min_w_0()
            .min_h_0()
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(56.))
                    .min_h_0()
                    .flex_1()
                    .px_4()
                    .py_3()
                    .gap_3()
                    .child(div().text_sm().font_medium().child("Search RustyWeb"))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .id("rustyweb-search-query")
                                    .test_support()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        Input::new(&self.input)
                                            .aria_label("Search RustyWeb")
                                            .cleanable(true),
                                    ),
                            )
                            .child(
                                Button::new("rustyweb-search-submit")
                                    .primary()
                                    .label("Search")
                                    .disabled(
                                        unavailable || text.trim().is_empty() || self.job.is_some(),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .children(Scope::ALL.map(|scope| {
                                Button::new(SharedString::from(format!(
                                    "rustyweb-scope-{}",
                                    scope.label()
                                )))
                                .small()
                                .outline()
                                .selected(self.scope == scope)
                                .label(scope.label())
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.set_scope(scope, cx)),
                                )
                            })),
                    )
                    .child(div().text_sm().text_color(muted).child(self.scope_help(cx)))
                    .when(
                        self.scope != Scope::Device && !self.history.is_empty(),
                        |panel| panel.child(self.render_history(&text, cx)),
                    )
                    .child(content),
            )
    }
}

impl SearchView {
    fn scope_help(&self, cx: &App) -> String {
        if self.scope == Scope::Device {
            return "This installation has no on-device search index.".into();
        }
        let Some(host) = self.controller.read(cx).search_host_name() else {
            return "Connect to a Theorem host to search.".into();
        };
        let sources = match self.scope {
            Scope::Host(HostSearchScope::Saved) => "Saved sources on",
            Scope::Host(HostSearchScope::Web) => "Web providers allowed by",
            Scope::Host(HostSearchScope::Both) => "Saved sources and web providers allowed by",
            Scope::Device => unreachable!(),
        };
        format!("{sources} {host}. Models and personal ranking are off.")
    }

    fn render_history(&self, text: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let prefix = text.trim_start().to_lowercase();
        let options = self
            .history
            .iter()
            .filter(|(query, _)| query.to_lowercase().starts_with(&prefix))
            .take(6)
            .cloned()
            .collect::<Vec<_>>();
        let view = cx.entity();
        Button::new("rustyweb-recent")
            .label("Recent searches")
            .small()
            .ghost()
            .disabled(options.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for (query, scope) in &options {
                    let view = view.clone();
                    let query = query.clone();
                    let scope = *scope;
                    menu = menu.item(
                        PopupMenuItem::new(format!("{query} · {}", scope.label())).on_click(
                            move |_, window, cx| {
                                view.update(cx, |this, cx| {
                                    this.set_scope(scope, cx);
                                    this.input.update(cx, |input, cx| {
                                        input.set_value(query.clone(), window, cx)
                                    });
                                    this.focus_query(window, cx);
                                });
                            },
                        ),
                    );
                }
                menu
            })
    }

    fn render_results(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let status: SharedString = if let Some(error) = &self.error {
            error_status(error).into()
        } else if let Some(results) = &self.results {
            result_status(results).into()
        } else if self.job.is_some() {
            "Searching…".into()
        } else {
            "".into()
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .when(!status.is_empty(), |panel| {
                panel.child(search_status(status, cx))
            })
            .when_some(self.preview.as_ref(), |panel, preview| {
                panel.child(
                    div()
                        .id("rustyweb-preview")
                        .min_h_0()
                        .flex_1()
                        .overflow_y_scroll()
                        .child(
                            v_flex()
                                .gap_2()
                                .child(div().text_sm().font_medium().child("Saved source preview"))
                                .child(div().text_sm().child("Ranking is still in progress."))
                                .children(preview.hits.iter().map(|hit| {
                                    v_flex()
                                        .id(format!("rustyweb-row-{}", hit.resource_key))
                                        .gap_1()
                                        .py_2()
                                        .child(
                                            div().text_sm().font_medium().child(hit.title.clone()),
                                        )
                                        .child(div().text_sm().child(hit.snippet.clone()))
                                })),
                        ),
                )
            })
            .when_some(self.results.as_ref(), |panel, results| {
                panel.child(self.render_ranked_window(results, cx))
            })
    }

    fn render_ranked_window(&self, results: &Results, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let matching = results
            .hits()
            .iter()
            .filter(|hit| self.facet.as_ref().is_none_or(|facet| facet.includes(hit)))
            .collect::<Vec<_>>();
        let shown = matching.len().min(self.shown);
        let loaded = results.hits().len();
        let scope = Scope::Host(results.query.scope()).label();
        let window_label = format!(
            "Showing {shown} of {loaded} loaded · {scope} · {}",
            results.query.text()
        );
        let broaden = results.query.broaden();
        let refresh = results.query.clone();
        v_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(div().text_sm().text_color(muted).child(window_label))
            .when_some(results.ranking.as_ref(), |panel, ranking| {
                let coverage = &ranking.coverage;
                panel.child(div().text_sm().text_color(muted).child(format!(
                    "Derived order · {} eligible of {} recorded candidates · {}",
                    coverage.qualified,
                    coverage.retained,
                    match (coverage.comparison.as_str(), coverage.truncated) {
                        ("incomplete", _) => "Incomplete comparison",
                        ("same_acquired_inputs", _) => "Compared on the same acquired inputs",
                        (_, true) => "Bounded pool",
                        _ => "Recorded pool",
                    },
                )))
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(self.render_facets(results.hits(), cx))
                    .when(self.facet.is_some(), |row| {
                        row.child(
                            Button::new("rustyweb-clear-facet")
                                .label("Clear filter")
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.reset_window();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("rustyweb-refresh")
                            .label("Search again")
                            .small()
                            .ghost()
                            .disabled(self.job.is_some())
                            .tooltip("Start a new search using the same query and scope")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start_query(refresh.refresh(), cx)
                            })),
                    )
                    .child(
                        Button::new("rustyweb-broaden")
                            .label("Search more broadly")
                            .small()
                            .ghost()
                            .disabled(broaden.is_none() || self.job.is_some())
                            .tooltip(
                                "Start a new run with more results per web provider in this scope",
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(query) = &broaden {
                                    this.start_query(query.refresh(), cx);
                                }
                            })),
                    )
                    .when(results.ranking.is_some(), |row| {
                        row.child(
                            Button::new("rustyweb-original-ranking")
                                .small()
                                .ghost()
                                .label("Original order")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(results) = &mut this.results {
                                        results.ranking = None;
                                    }
                                    this.reset_window();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(self.render_tools(results, cx)),
            )
            .child(
                div()
                    .id("rustyweb-results-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        v_flex().gap_2().children(
                            matching
                                .iter()
                                .take(shown)
                                .map(|hit| self.render_hit(hit, results, cx)),
                        ),
                    )
                    .when(shown < matching.len(), |list| {
                        list.child(
                            Button::new("rustyweb-more")
                                .label("More loaded results")
                                .small()
                                .outline()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.shown += PAGE_SIZE;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(shown == 0 && loaded != 0, |panel| {
                panel.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child("No loaded results match this filter."),
                )
            })
    }

    fn render_facets(&self, hits: &[SearchHit], cx: &mut Context<Self>) -> impl IntoElement {
        let mut counts = std::collections::BTreeMap::new();
        for hit in hits {
            *counts.entry(Facet::Kind(hit.kind())).or_insert(0usize) += 1;
            if let Some(domain) = hit
                .web_url()
                .and_then(|url| url.host_str().map(str::to_owned))
            {
                *counts.entry(Facet::Domain(domain)).or_insert(0) += 1;
            }
        }
        let view = cx.entity();
        let label = self
            .facet
            .as_ref()
            .map_or("Filter loaded results", Facet::label)
            .to_owned();
        Button::new("rustyweb-facet")
            .label(label)
            .small()
            .outline()
            .disabled(counts.is_empty())
            .dropdown_menu(move |mut menu, _, _| {
                for (facet, count) in &counts {
                    let facet = facet.clone();
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(format!("{} ({count})", facet.label())).on_click(
                            move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.reset_window();
                                    this.facet = Some(facet.clone());
                                    cx.notify();
                                });
                            },
                        ),
                    );
                }
                menu
            })
    }

    fn render_hit(&self, hit: &SearchHit, results: &Results, cx: &mut Context<Self>) -> AnyElement {
        let inspect = results.operations.supports_inspect();
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let title = if hit.title.is_empty() {
            hit.kind().label()
        } else {
            &hit.title
        };
        let source = source_label(hit);
        let key = hit.resource_key.clone();
        let inspect_key = key.clone();
        let title_key = key.clone();
        let url = hit.web_url();
        let title_button = Button::new(format!("rustyweb-result-{key}"))
            .small()
            .link()
            .label(title.to_owned())
            .disabled(url.is_none() && !inspect)
            .on_click(cx.listener(move |view, _, window, cx| {
                if let Some(url) = &url {
                    cx.open_url(url.as_str());
                } else {
                    view.inspect(Some(title_key.clone()), window, cx);
                }
            }));
        let inspect_button = Button::new(format!("rustyweb-inspect-{key}"))
            .small()
            .ghost()
            .label("Inspect")
            .accessibility_label(format!("Inspect {title}"))
            .disabled(!inspect)
            .when_some(self.row_focus.get(&key), |button, focus| {
                button.track_focus(focus)
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                view.inspect(Some(inspect_key.clone()), window, cx)
            }));
        let link_actions = self.source_actions(hit, title, results, cx);
        v_flex()
            .id(format!("rustyweb-row-{key}"))
            .test_support()
            .w_full()
            .min_w_0()
            .gap_1()
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(title_button)
            .child(div().text_xs().text_color(muted).child(source))
            .when(!hit.snippet.is_empty(), |row| {
                row.child(div().text_sm().child(hit.snippet.clone()))
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(inspect_button)
                    .child(link_actions),
            )
            .into_any_element()
    }

    fn source_actions(
        &self,
        hit: &SearchHit,
        title: &str,
        results: &Results,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use platinum_theorem::rustyweb::{ExplainTarget, ReplayAction};
        let view = cx.entity();
        let hit = hit.clone();
        let operations = results.operations.clone();
        let busy = self.job.is_some();
        Button::new(format!("rustyweb-source-actions-{}", hit.resource_key))
            .small()
            .ghost()
            .label("Source")
            .accessibility_label(format!("Source actions for {title}"))
            .dropdown_menu(move |mut menu, _, _| {
                if let Some(domain) = hit
                    .web_url()
                    .and_then(|url| url.host_str().map(str::to_owned))
                {
                    let copy = hit.clone();
                    let background = hit.clone();
                    let view_background = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new("Copy source link").on_click(move |_, _, cx| {
                                SearchView::copy_source(&copy, cx);
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Open in background").on_click(move |_, _, cx| {
                                view_background.read(cx).open_in_background(&background, cx);
                            }),
                        )
                        .item(SearchView::replay_item(
                            "Prefer this domain for this run",
                            ReplayAction::PreferDomain(domain),
                            &operations,
                            busy,
                            &view,
                        ));
                }
                menu.item(SearchView::replay_item(
                    "Why this result?",
                    ReplayAction::Explain(ExplainTarget::ResourceKey(hit.resource_key.clone())),
                    &operations,
                    busy,
                    &view,
                ))
                .item(SearchView::replay_item(
                    "Open original evidence",
                    ReplayAction::Verify(hit.resource_key.clone()),
                    &operations,
                    busy,
                    &view,
                ))
            })
            .into_any_element()
    }

    fn render_inspector(&self, inspector: &Inspector, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("rustyweb-inspector")
            .test_support()
            .min_h_0()
            .flex_1()
            .gap_2()
            .child(
                h_flex().child(
                    Button::new("rustyweb-inspector-back")
                        .small()
                        .outline()
                        .label("Back to results")
                        .track_focus(&self.inspector_focus)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_inspector(window, cx)),
                        ),
                ),
            )
            .child(
                div()
                    .id("rustyweb-inspector-scroll")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(match inspector {
                        Inspector::Pending(_) | Inspector::PendingProjection => {
                            search_status("Checking current access…".into(), cx).into_any_element()
                        }
                        Inspector::Failed(message) => {
                            search_status(message.clone().into(), cx).into_any_element()
                        }
                        Inspector::Ready { key, run } => inspect_details(key.as_deref(), run, cx),
                        Inspector::MissingSource(input) => self.render_missing_source(input, cx),
                        Inspector::Projection(reply) => self.render_projection(reply, cx),
                        Inspector::Map(run) => self.render_evidence_map(run, cx),
                    }),
            )
    }
}

fn search_status(text: SharedString, cx: &App) -> impl IntoElement {
    div()
        .id("rustyweb-status")
        .role(Role::Status)
        .aria_label(text.clone())
        .test_support()
        .text_sm()
        .text_color(cx.theme().foreground)
        .child(text)
}

fn source_label(hit: &SearchHit) -> String {
    let mut fields = vec![hit.kind().label().to_owned(), hit.lane.label().to_owned()];
    if let Some(host) = hit
        .web_url()
        .and_then(|url| url.host_str().map(str::to_owned))
    {
        fields.push(host);
    }
    if let Some(date) = &hit.published_at {
        fields.push(date.clone());
    }
    fields.join(" · ")
}

fn inspect_details(key: Option<&str>, run: &SearchRun, cx: &App) -> AnyElement {
    let hit = key.and_then(|key| run.hits.iter().find(|hit| hit.resource_key == key));
    let providers = if run.observation.attempted_providers.is_empty() {
        "None reported".to_owned()
    } else {
        run.observation.attempted_providers.join(", ")
    };
    let mut panel = v_flex()
        .gap_2()
        .text_sm()
        .child(div().font_medium().child("Run details"))
        .child(format!("Run {}", run.run_id))
        .child(format!("Providers attempted · {providers}"))
        .when_some(run.receipt.coverage.as_ref(), |panel, coverage| {
            panel.child(format!("Ranked pool · {}", coverage.ranked))
        })
        .when_some(run.receipt.query_receipt_id.as_ref(), |panel, receipt| {
            panel.child(format!("Receipt {receipt}"))
        })
        .when_some(
            run.receipt.index_generation.as_ref(),
            |panel, generation| panel.child(format!("Saved index {generation}")),
        );
    if let Some(hit) = hit {
        panel = panel
            .child(div().font_medium().child(hit.title.clone()))
            .child(source_label(hit))
            .child(format!("Resource {}", hit.resource_key))
            .child(hit.snippet.clone())
            .when(!hit.providers.is_empty(), |panel| {
                panel.child(format!("Credited to {}", hit.providers.join(", ")))
            })
            .when_some(hit.evidence_span.as_ref(), |panel, span| {
                panel
                    .child(format!(
                        "Snapshot {} · bytes {}–{}",
                        span.snapshot_id, span.byte_start, span.byte_end
                    ))
                    .child("Opening the original snapshot is unavailable.")
            });
        if let Some(rank) = run
            .receipt
            .rank_explanations
            .iter()
            .find(|rank| Some(rank.resource_id.as_str()) == key)
        {
            panel = panel.child(format!(
                "Recorded rank {} · baseline {}",
                rank.personalized_rank, rank.baseline_rank
            ));
        }
    } else if key.is_some() {
        panel = panel.child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child("This resource is no longer available in the run."),
        );
    }
    panel.into_any_element()
}

fn error_status(error: &SearchError) -> &'static str {
    match error {
        SearchError::Offline => "The Theorem host is offline. Reconnect and search again.",
        SearchError::Unavailable => "RustyWeb search is unavailable on this Theorem host.",
        SearchError::Access => {
            "Search access changed. Check your Theorem account or source access."
        }
        SearchError::Refused(reason) => match reason {
            SearchReason::IndexPending => {
                "Saved sources are still being indexed. Try again shortly."
            }
            SearchReason::IndexMissing => "Saved sources are unavailable on this host.",
            SearchReason::IndexBuildFailed => "The host could not search its saved sources.",
            SearchReason::NoProvider | SearchReason::AllProvidersFailed => {
                "Web search unavailable."
            }
            SearchReason::ProviderNotAllowed => {
                "Theorem does not allow these web providers for your account."
            }
            SearchReason::Deadline => "Search took too long. Try a narrower query.",
            SearchReason::Cancelled => "Search cancelled.",
            SearchReason::InvalidRequest => {
                "The host could not run this query. Check the query and scope."
            }
            _ => "Search could not finish. Try again.",
        },
        _ => "Search could not finish. Try again.",
    }
}

fn result_status(results: &Results) -> &'static str {
    let observation = &results.run.observation;
    match (
        observation.reason,
        observation.coverage,
        results.run.hits.is_empty(),
    ) {
        (SearchReason::NoProvider, _, _) => "Web search unavailable.",
        (SearchReason::Partial, _, true) => {
            "No verified matches yet. Some sources could not be checked."
        }
        (SearchReason::Partial, _, false) => "Partial results. Some sources could not be checked.",
        (SearchReason::CompleteEmpty, SearchCoverage::RetainedOnly, _) => {
            "No matches in saved sources."
        }
        (SearchReason::CompleteEmpty, SearchCoverage::SpecializedSources, _) => {
            "No matches in the specialized sources searched."
        }
        (SearchReason::CompleteEmpty, _, _) => "No matches in the sources searched.",
        (_, SearchCoverage::SpecializedSources, _) => "Specialized sources searched.",
        (_, SearchCoverage::RetainedOnly, _) if results.query.scope() == HostSearchScope::Both => {
            "Showing saved sources. Web search unavailable."
        }
        (_, _, true) => "No verified matches yet.",
        _ => "",
    }
}
