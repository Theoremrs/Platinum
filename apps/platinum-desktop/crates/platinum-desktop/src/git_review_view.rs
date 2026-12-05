use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::diff::{Diff, DiffFile, DiffMode, DiffState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled, Subscription, Window, div, prelude::FluentBuilder as _, rems,
};

use crate::controller::DesktopController;

/// Multi-repository Git, Hunk Commit, and Anchored Review panel (`PTD-017`, `PTD-020`, `PTD-021`, `PTD-AT-11`, `PTD-AT-14`).
///
/// Renders unified/split diffs via GPUI Kit `Diff` + `DiffState`, displays exact
/// repository HEAD & dirty hunk counts, lets users select individual hunks per
/// repository, prepares and confirms selected-hunk commits with stale-HEAD refusal,
/// and manages anchored review drafts.
pub struct GitReviewView {
    controller: Entity<DesktopController>,
    diff_state: Entity<DiffState>,
    commit_input: Entity<InputState>,
    last_patch_signature: String,
    _subscriptions: Vec<Subscription>,
}

impl GitReviewView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff_state = cx.new(|cx| DiffState::new(Vec::<DiffFile>::new(), cx));
        let commit_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Commit message for selected hunks…")
        });
        let ctrl_for_commit = controller.clone();
        let commit_sub = cx.subscribe(&commit_input, move |_, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let msg = state.read(cx).value().to_string();
                ctrl_for_commit.update(cx, |ctrl, _| {
                    ctrl.commit_message = msg;
                });
            }
        });
        let ctrl_sub = cx.observe(&controller, |this, ctrl, cx| {
            this.sync_diff_state(&ctrl, cx);
            cx.notify();
        });
        let diff_sub = cx.observe(&diff_state, |_, _, cx| cx.notify());

        let mut view = Self {
            controller: controller.clone(),
            diff_state,
            commit_input,
            last_patch_signature: String::new(),
            _subscriptions: vec![commit_sub, ctrl_sub, diff_sub],
        };
        view.sync_diff_state(&controller, cx);
        view
    }

    fn sync_diff_state(&mut self, controller: &Entity<DesktopController>, cx: &mut Context<Self>) {
        let ctrl = controller.read(cx);
        let selected_repo = ctrl.selected_repo_id.clone();
        let combined_patch = selected_repo
            .as_ref()
            .and_then(|rid| ctrl.repo_diffs.get(rid))
            .map(|group| group.raw_diff.clone())
            .unwrap_or_default();

        if combined_patch == self.last_patch_signature {
            return;
        }
        self.last_patch_signature = combined_patch.clone();

        let parsed_files = if combined_patch.trim().is_empty() {
            Vec::new()
        } else {
            DiffFile::parse(&combined_patch).unwrap_or_default()
        };
        self.diff_state.update(cx, |state, cx| {
            state.set_files(parsed_files, cx);
        });
    }
}

impl Render for GitReviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let repos = ctrl.workspace_repos.clone();
        let selected_repo = ctrl.selected_repo_id.clone();
        let active_group = selected_repo
            .as_ref()
            .and_then(|rid| ctrl.repo_diffs.get(rid))
            .cloned();
        let hunks = active_group
            .as_ref()
            .map(|g| g.hunks.clone())
            .unwrap_or_default();
        let head_short = active_group
            .as_ref()
            .map(|g| g.head[..8.min(g.head.len())].to_string())
            .unwrap_or_else(|| "--------".to_string());
        let selected_hunks = ctrl.selected_hunk_keys.clone();
        let has_prepared = ctrl.prepared_commit.is_some();
        let git_error = ctrl.last_git_error.clone();
        let git_status = ctrl.last_git_status.clone();
        let reviews: Vec<_> = ctrl.scm.review_drafts().cloned().collect();
        let current_mode = self.diff_state.read(cx).mode();

        let ctrl_refresh = self.controller.clone();
        let ctrl_prepare = self.controller.clone();
        let ctrl_confirm = self.controller.clone();
        let ctrl_close = self.controller.clone();
        let diff_state_mode = self.diff_state.clone();
        let selected_repo_for_prepare = selected_repo.clone();

        v_flex()
            .id("platinum-git-review-panel")
            .w(rems(32.0))
            .min_w(rems(24.0))
            .h_full()
            .min_h_0()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(IconName::FileDiff).xsmall())
                            .child(div().text_xs().font_semibold().child("Git & Review"))
                            .child(
                                Tag::secondary()
                                    .xsmall()
                                    .child(format!("HEAD {head_short}")),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("platinum-diff-mode-toggle")
                                    .xsmall()
                                    .ghost()
                                    .label(match current_mode {
                                        DiffMode::Unified => "Split",
                                        _ => "Unified",
                                    })
                                    .on_click(move |_, _, cx| {
                                        diff_state_mode.update(cx, |s, cx| {
                                            let next = match s.mode() {
                                                DiffMode::Unified => DiffMode::Split,
                                                _ => DiffMode::Unified,
                                            };
                                            s.set_mode(next, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-git-refresh")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .on_click(move |_, _, cx| {
                                        ctrl_refresh.update(cx, |ctrl, cx| {
                                            let _ = ctrl.refresh_repo_diffs(cx);
                                            ctrl.check_review_drafts_staleness(cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-git-close")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::X)
                                    .on_click(move |_, _, cx| {
                                        ctrl_close.update(cx, |ctrl, cx| {
                                            ctrl.diff_panel_open = false;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_1p5()
                    .flex_wrap()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .children(repos.into_iter().map(|repo| {
                        let is_selected = selected_repo.as_ref() == Some(&repo.repository_id);
                        let repo_hunks = ctrl
                            .repo_diffs
                            .get(&repo.repository_id)
                            .map_or(0, |g| g.hunks.len());
                        let ctrl_sel = self.controller.clone();
                        let rid = repo.repository_id.clone();
                        Button::new(SharedString::from(format!(
                            "git-repo-btn-{}",
                            repo.repository_id.as_str()
                        )))
                        .xsmall()
                        .icon(IconName::GitBranch)
                        .label(format!("{} ({repo_hunks})", repo.label))
                        .when(is_selected, |b| b.primary())
                        .when(!is_selected, |b| b.outline())
                        .on_click(move |_, _, cx| {
                            let rid = rid.clone();
                            ctrl_sel.update(cx, |ctrl, cx| {
                                ctrl.selected_repo_id = Some(rid);
                                let _ = ctrl.refresh_repo_diffs(cx);
                            });
                        })
                    })),
            )
            .when_some(git_error, |el, err| {
                el.child(
                    div().px_3().pt_2().child(
                        Alert::error("platinum-git-error", err).title("Git operation refused"),
                    ),
                )
            })
            .when_some(git_status, |el, status| {
                el.child(
                    div()
                        .px_3()
                        .pt_2()
                        .child(Alert::success("platinum-git-status", status)),
                )
            })
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .child(format!("Selected Hunks ({} available)", hunks.len())),
                            )
                            .when(has_prepared, |row| {
                                row.child(Tag::info().outline().xsmall().child("HEAD locked"))
                            }),
                    )
                    .children(hunks.into_iter().enumerate().map(|(hunk_idx, hunk)| {
                        let rid = selected_repo.clone();
                        let key = rid
                            .as_ref()
                            .map(|r| format!("{}::{hunk_idx}", r.as_str()))
                            .unwrap_or_default();
                        let checked = selected_hunks.contains(&key);
                        let ctrl_toggle = self.controller.clone();
                        Checkbox::new(SharedString::from(format!("hunk-cb-{key}")))
                            .xsmall()
                            .checked(checked)
                            .label(format!("{} · {}", hunk.path, hunk.header.trim()))
                            .on_click(move |_, _, cx| {
                                if let Some(ref r) = rid {
                                    let r = r.clone();
                                    ctrl_toggle.update(cx, |ctrl, cx| {
                                        ctrl.toggle_hunk_selection(&r, hunk_idx, cx);
                                    });
                                }
                            })
                    }))
                    .child(Input::new(&self.commit_input).small())
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("platinum-git-prepare")
                                    .outline()
                                    .xsmall()
                                    .icon(IconName::GitCommitHorizontal)
                                    .label("Prepare hunks")
                                    .on_click(move |_, _, cx| {
                                        if let Some(ref rid) = selected_repo_for_prepare {
                                            let rid = rid.clone();
                                            ctrl_prepare.update(cx, |ctrl, cx| {
                                                let msg = if ctrl.commit_message.trim().is_empty() {
                                                    "Selected hunk commit".to_string()
                                                } else {
                                                    ctrl.commit_message.clone()
                                                };
                                                if let Err(err) =
                                                    ctrl.prepare_selected_hunk_commit(&rid, msg, cx)
                                                {
                                                    ctrl.last_git_error = Some(err.to_string());
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("platinum-git-commit-confirm")
                                    .primary()
                                    .xsmall()
                                    .disabled(!has_prepared)
                                    .label("Confirm commit")
                                    .on_click(move |_, _, cx| {
                                        ctrl_confirm.update(cx, |ctrl, cx| {
                                            let _ = ctrl.confirm_selected_hunk_commit(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(Diff::new(&self.diff_state)))
            .when(!reviews.is_empty(), |el| {
                el.child(
                    v_flex()
                        .px_3()
                        .py_2()
                        .gap_1p5()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar)
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(Icon::new(IconName::GitPullRequest).xsmall())
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .child(format!("Anchored Reviews ({})", reviews.len())),
                                ),
                        )
                        .children(reviews.into_iter().map(|draft| {
                            let ctrl_reanchor = self.controller.clone();
                            let draft_id = draft.draft_id.clone();
                            h_flex()
                                .p_2()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .truncate()
                                                .child(format!("{}:{}", draft.path, draft.line)),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(draft.body),
                                        ),
                                )
                                .when(draft.stale, |row| {
                                    row.child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .gap_1()
                                            .child(
                                                Tag::warning()
                                                    .outline()
                                                    .xsmall()
                                                    .child("Stale HEAD"),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "reanchor-{}",
                                                    draft.draft_id
                                                )))
                                                .xsmall()
                                                .outline()
                                                .label("Re-anchor")
                                                .on_click(move |_, _, cx| {
                                                    let id = draft_id.clone();
                                                    ctrl_reanchor.update(cx, |ctrl, cx| {
                                                        ctrl.reanchor_review_draft(&id, cx);
                                                    });
                                                }),
                                            ),
                                    )
                                })
                                .when(!draft.stale, |row| {
                                    row.child(Tag::success().outline().xsmall().child("Anchored"))
                                })
                        })),
                )
            })
    }
}
