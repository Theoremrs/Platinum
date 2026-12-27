//! What a source's last run did, shown in the source's own row (§1): a few
//! items, what became of each, and why when asked.

use std::collections::BTreeMap;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::test::TestSupportExt as _;
use gpui_kit::{AnyElement, App, Entity, SharedString, div};
use platinum_core::sources::SourceConnectionSummary;
use platinum_theorem::memory::{BeliefAssessmentView, RunEventItem};

use crate::controller::DesktopController;
use crate::memory_controller::MemoryAction;

/// How many items are shown as examples.
const EXAMPLES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Example {
    title: Option<String>,
    what: String,
    at: String,
    explain_id: Option<String>,
    disposition: String,
}

const BECAME: [(&str, &str); 7] = [
    ("admitted", "Filed"),
    ("excluded", "Left out"),
    ("quarantined", "Held for another try"),
    ("duplicate_route", "Already filed from another source"),
    ("conflict_held", "Held because two versions disagree"),
    ("historical_appended", "Kept as an earlier version"),
    ("failed", "Failed"),
];

/// What became of an item, in words. A stage name is not a place.
fn became(disposition: &str, searchable: bool) -> String {
    let what = BECAME
        .iter()
        .find(|(key, _)| *key == disposition)
        .map(|(_, said)| *said)
        .unwrap_or("Read");
    if searchable {
        format!("{what}, now searchable")
    } else {
        what.to_string()
    }
}

/// One line per item, and one of each outcome before a second of any.
fn examples(events: &[RunEventItem]) -> Vec<Example> {
    let mut items: BTreeMap<&str, (Example, bool)> = BTreeMap::new();
    for event in events {
        let Some(item) = event.item_ref.as_deref() else {
            continue;
        };
        let (example, searchable) = items.entry(item).or_insert_with(|| {
            let example = Example {
                title: None,
                what: String::new(),
                at: event.at.clone(),
                explain_id: None,
                disposition: String::new(),
            };
            (example, false)
        });
        // A later stage says how far the item got, not what was decided.
        if event.disposition == "searchable" {
            *searchable = true;
        } else {
            example.disposition = event.disposition.clone();
        }
        example.at = event.at.clone();
        example.title = event.title.clone().or(example.title.take());
        example.explain_id = event.explain_id.clone().or(example.explain_id.take());
    }
    let mut all: Vec<Example> = items
        .into_values()
        .map(|(mut example, searchable)| {
            example.what = became(&example.disposition, searchable);
            example
        })
        .collect();
    let mut seen = BTreeMap::new();
    all.sort_by_cached_key(|example| {
        let nth = seen.entry(example.disposition.clone()).or_insert(0_usize);
        *nth += 1;
        *nth
    });
    all.truncate(EXAMPLES);
    all
}

fn line(text: impl Into<SharedString>, cx: &App) -> gpui_kit::Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn reason_lines(view: &BeliefAssessmentView, cx: &App) -> Vec<gpui_kit::Div> {
    let quotes = view
        .justifications
        .iter()
        .flat_map(|justification| &justification.premises)
        .filter_map(|premise| premise.quote.as_deref())
        .filter(|quote| !quote.is_empty())
        .map(|quote| line(format!("“{quote}”"), cx));
    std::iter::once(div().text_xs().child(view.display_value.clone()))
        .chain(quotes)
        .collect()
}

pub(crate) fn source_changes(
    controller: &Entity<DesktopController>,
    source: &SourceConnectionSummary,
    cx: &App,
) -> AnyElement {
    let memory = &controller.read(cx).memory;
    let id = source.id.as_str();
    let run = memory.runs.get(id);
    let found = run.map(|run| examples(&run.events)).unwrap_or_default();
    let nothing = match run {
        Some(run) if !run.completed => Some("Still importing."),
        Some(_) if found.is_empty() => Some("The last import changed nothing."),
        Some(_) => None,
        None if source.last_run_id.is_none() => {
            Some("Nothing has been imported from this source yet.")
        }
        None => Some("Reading what the last import did…"),
    };
    v_flex()
        .id(SharedString::from(format!("src-changes-{id}")))
        .test_support()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_semibold()
                .child("From the last import"),
        )
        .children(nothing.map(|text| line(text, cx)))
        .children(found.into_iter().enumerate().map(|(ix, example)| {
            let reason = example
                .explain_id
                .as_ref()
                .and_then(|explain| memory.item_reasons.get(explain));
            let why = example
                .explain_id
                .clone()
                .filter(|_| reason.is_none())
                .map(|explain_id| {
                    let controller = controller.clone();
                    Button::new(SharedString::from(format!("src-why-{id}-{ix}")))
                        .xsmall()
                        .outline()
                        .label("Why")
                        .on_click(move |_, _, cx| {
                            let explain_id = explain_id.clone();
                            controller.update(cx, |ctrl, cx| {
                                ctrl.run_memory(MemoryAction::WhyItem { explain_id }, cx);
                            });
                        })
                });
            let day = example.at.get(..10).unwrap_or(&example.at).to_string();
            v_flex()
                .id(SharedString::from(format!("src-change-{id}-{ix}")))
                .test_support()
                .gap_1()
                .children(
                    example
                        .title
                        .as_ref()
                        .map(|title| div().text_xs().child(title.clone())),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(line(format!("{} · {day}", example.what), cx))
                        .children(why),
                )
                .children(reason.map(|view| {
                    v_flex()
                        .id(SharedString::from(format!("src-reason-{id}-{ix}")))
                        .test_support()
                        .pl_2()
                        .children(reason_lines(view, cx))
                }))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(item: &str, disposition: &str) -> RunEventItem {
        RunEventItem {
            seq: 0,
            stage: disposition.into(),
            item_ref: Some(item.into()),
            explain_id: Some(format!("item:{item}")),
            disposition: disposition.into(),
            title: None,
            detail: None,
            at: "2026-11-29T12:00:00Z".into(),
        }
    }

    #[test]
    fn an_item_is_named_when_the_owner_names_it() {
        let mut named = event("a", "admitted");
        named.title = Some("Fixing the build".into());
        let found = examples(&[named, event("a", "searchable")]);
        assert_eq!(found[0].title.as_deref(), Some("Fixing the build"));
    }

    #[test]
    fn each_item_is_one_line_and_every_outcome_is_shown_before_repeats() {
        let mut events: Vec<RunEventItem> = (0..8)
            .map(|n| event(&format!("filed-{n}"), "admitted"))
            .collect();
        events.push(event("filed-0", "searchable"));
        events.push(event("left", "excluded"));
        let found = examples(&events);
        assert_eq!(found.len(), EXAMPLES);
        assert_eq!(found[0].what, "Filed, now searchable");
        assert!(found.iter().any(|example| example.what == "Left out"));
        assert!(found.iter().all(|example| !example.what.contains("filed-")));
    }
}
