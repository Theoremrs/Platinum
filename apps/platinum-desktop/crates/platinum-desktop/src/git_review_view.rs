use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::{
    Anchor, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, px, rems,
};

use crate::controller::DesktopController;

/// Multi-repository Code Review, Changed Files, Branch Switcher & Selective
/// File/Hunk Commit surface (`PTD-017`, `PTD-020`, `PTD-021`, `P3-10`, `P4-03`, `F12`).
pub struct GitReviewView {
    controller: Entity<DesktopController>,
    commit_input: Entity<InputState>,
    review_notes_expanded: bool,
    _subscriptions: Vec<Subscription>,
}

impl GitReviewView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let commit_input = cx.new(|cx| InputState::new(window, cx).placeholder("Commit message…"));
        let ctrl_for_commit = controller.clone();
        let commit_sub = cx.subscribe(&commit_input, move |_, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let msg = state.read(cx).value().to_string();
                ctrl_for_commit.update(cx, |ctrl, _| {
                    ctrl.commit_message = msg;
                });
            }
        });
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());

        Self {
            controller,
            commit_input,
            review_notes_expanded: false,
            _subscriptions: vec![commit_sub, ctrl_sub],
        }
    }
}

impl Render for GitReviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let d = ctrl.appearance.resolved_density();
        let repos = ctrl.workspace_repos.clone();
        let selected_repo = ctrl.selected_repo_id.clone();
        let expanded = ctrl.diff_panel_expanded;
        let active_group = selected_repo
            .as_ref()
            .and_then(|rid| ctrl.repo_diffs.get(rid))
            .cloned();
        let active_status = selected_repo
            .as_ref()
            .and_then(|rid| ctrl.repo_statuses.get(rid))
            .cloned();
        let active_branches = selected_repo
            .as_ref()
            .and_then(|rid| ctrl.repo_branches.get(rid))
            .cloned()
            .unwrap_or_default();
        let current_branch = active_status
            .as_ref()
            .and_then(|s| s.branch.clone())
            .unwrap_or_else(|| "detached".to_string());
        let changed_files = active_status
            .as_ref()
            .map(|s| s.changes.clone())
            .unwrap_or_default();
        let hunks = active_group
            .as_ref()
            .map(|g| g.hunks.clone())
            .unwrap_or_default();
        let selected_hunks = ctrl.selected_hunk_keys.clone();
        let selected_files = ctrl.selected_file_keys.clone();
        let selected_hunk_count = selected_repo
            .as_ref()
            .map(|rid| {
                hunks
                    .iter()
                    .enumerate()
                    .filter(|(ix, _)| selected_hunks.contains(&format!("{}::{ix}", rid.as_str())))
                    .count()
            })
            .unwrap_or(0);
        let selected_file_count = selected_repo
            .as_ref()
            .map(|rid| {
                changed_files
                    .iter()
                    .filter(|f| selected_files.contains(&format!("{}::{}", rid.as_str(), f.path)))
                    .count()
            })
            .unwrap_or(0);
        let git_error = ctrl.last_git_error.clone();
        let git_status = ctrl.last_git_status.clone();
        let reviews: Vec<_> = ctrl.scm.review_drafts().cloned().collect();

        let ctrl_expand = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let ctrl_commit = self.controller.clone();
        let ctrl_close = self.controller.clone();
        let ctrl_branch = self.controller.clone();
        let selected_repo_for_commit = selected_repo.clone();
        let selected_repo_for_branch = selected_repo.clone();

        let panel_width = if expanded { rems(56.0) } else { rems(32.0) };

        v_flex()
            .id("platinum-git-review-panel")
            .w(panel_width)
            .min_w(rems(24.0))
            .h_full()
            .min_h_0()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            // Review header with branch switcher, honest PR action, expand/refresh/close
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
                            .min_w_0()
                            .gap_1p5()
                            .items_center()
                            .child(Icon::new(IconName::FileDiff).xsmall())
                            .child(div().text_xs().font_semibold().child("Code Review"))
                            .when(!active_branches.is_empty(), |row| {
                                let branches_menu = active_branches.clone();
                                let rid_br = selected_repo_for_branch.clone();
                                row.child(
                                    Button::new("platinum-git-branch-picker")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::GitBranch)
                                        .label(current_branch)
                                        .dropdown_menu_with_anchor(
                                            Anchor::TopLeft,
                                            move |mut menu, _, _| {
                                                for b in &branches_menu {
                                                    let bname = b.name.clone();
                                                    let c = ctrl_branch.clone();
                                                    let rid_b = rid_br.clone();
                                                    menu = menu.item(
                                                        PopupMenuItem::new(if b.is_current {
                                                            format!("✓ {}", b.name)
                                                        } else {
                                                            b.name.clone()
                                                        })
                                                        .on_click(move |_, _, cx| {
                                                            if let Some(ref rid) = rid_b {
                                                                c.update(cx, |ctrl, cx| {
                                                                    let _ = ctrl
                                                                        .checkout_repo_branch(
                                                                            rid, &bname, cx,
                                                                        );
                                                                });
                                                            }
                                                        }),
                                                    );
                                                }
                                                menu
                                            },
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new("platinum-git-pr")
                                    .xsmall()
                                    .ghost()
                                    .disabled(true)
                                    .label("PR")
                                    .tooltip("Pull request publishing is not yet implemented for this Git host"),
                            )
                            .child(
                                Button::new("platinum-git-expand")
                                    .xsmall()
                                    .ghost()
                                    .icon(if expanded {
                                        IconName::Minimize2
                                    } else {
                                        IconName::Maximize2
                                    })
                                    .accessibility_label(if expanded {
                                        "Compact review"
                                    } else {
                                        "Expand review"
                                    })
                                    .on_click(move |_, _, cx| {
                                        ctrl_expand.update(cx, |ctrl, cx| {
                                            ctrl.diff_panel_expanded = !ctrl.diff_panel_expanded;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-git-refresh")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::RefreshCw)
                                    .accessibility_label("Refresh diffs")
                                    .on_click(move |_, _, cx| {
                                        ctrl_refresh.update(cx, |ctrl, cx| {
                                            ctrl.last_git_error = None;
                                            ctrl.refresh_repo_diffs_async(cx);
                                            ctrl.check_review_drafts_staleness(cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-git-close")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::X)
                                    .accessibility_label("Close review")
                                    .on_click(move |_, _, cx| {
                                        ctrl_close.update(cx, |ctrl, cx| {
                                            ctrl.diff_panel_open = false;
                                            ctrl.diff_panel_expanded = false;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            // Multi-repo switcher strip
            .when(!repos.is_empty(), |el| {
                el.child(
                    h_flex()
                        .px_3()
                        .py_1p5()
                        .gap_1p5()
                        .flex_wrap()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar)
                        .children(repos.into_iter().map(|repo| {
                            let is_selected = selected_repo.as_ref() == Some(&repo.repository_id);
                            let repo_changes = ctrl
                                .repo_statuses
                                .get(&repo.repository_id)
                                .map_or(0, |s| s.changes.len());
                            let ctrl_sel = self.controller.clone();
                            let rid = repo.repository_id.clone();
                            Button::new(SharedString::from(format!(
                                "git-repo-btn-{}",
                                repo.repository_id.as_str()
                            )))
                            .xsmall()
                            .icon(IconName::GitBranch)
                            .label(if repo_changes > 0 {
                                format!("{} ({repo_changes})", repo.label)
                            } else {
                                repo.label
                            })
                            .when(is_selected, |b| b.primary())
                            .when(!is_selected, |b| b.ghost())
                            .on_click(move |_, _, cx| {
                                let rid = rid.clone();
                                ctrl_sel.update(cx, |ctrl, cx| {
                                    ctrl.selected_repo_id = Some(rid);
                                    ctrl.refresh_repo_diffs_async(cx);
                                    cx.notify();
                                });
                            })
                        })),
                )
            })
            // Per-file status strip (whole-file selection + Open in Files)
            .when(!changed_files.is_empty(), |el| {
                el.child(
                    v_flex()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar.opacity(0.6))
                        .child(
                            div()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.muted_foreground)
                                .child(format!("Changed files ({})", changed_files.len())),
                        )
                        .children(changed_files.iter().enumerate().map(|(ix, f)| {
                            let rid_opt = selected_repo.clone();
                            let fkey = rid_opt
                                .as_ref()
                                .map(|r| format!("{}::{}", r.as_str(), f.path))
                                .unwrap_or_default();
                            let checked = selected_files.contains(&fkey);
                            let c_toggle = self.controller.clone();
                            let c_open = self.controller.clone();
                            let rid_t = rid_opt.clone();
                            let rid_o = rid_opt;
                            let path_t = f.path.clone();
                            let path_o = f.path.clone();
                            let status_badge = match (f.index_status, f.worktree_status) {
                                ('?', '?') => "Untracked",
                                (idx, ' ') if idx != ' ' => "Staged",
                                (' ', wt) if wt != ' ' => "Modified",
                                _ => "Staged + Modified",
                            };
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    Checkbox::new(SharedString::from(format!("git-file-cb-{ix}")))
                                        .xsmall()
                                        .checked(checked)
                                        .label(f.path.clone())
                                        .on_click(move |_, _, cx| {
                                            if let Some(ref r) = rid_t {
                                                let r = r.clone();
                                                let p = path_t.clone();
                                                c_toggle.update(cx, |ctrl, cx| {
                                                    ctrl.toggle_file_selection(&r, &p, cx);
                                                });
                                            }
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(status_badge),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "git-open-file-{ix}"
                                            )))
                                            .xsmall()
                                            .ghost()
                                            .label("Open")
                                            .on_click(move |_, _, cx| {
                                                if let Some(ref r) = rid_o {
                                                    let r = r.clone();
                                                    let p = path_o.clone();
                                                    c_open.update(cx, |ctrl, cx| {
                                                        let _ = ctrl
                                                            .open_repo_file_in_files_view(
                                                                &r, &p, cx,
                                                            );
                                                    });
                                                }
                                            }),
                                        ),
                                )
                        })),
                )
            })
            .when_some(git_error, |el, err| {
                el.child(
                    div().px_3().pt_2().child(
                        Alert::error("platinum-git-error", err).title("Changes need attention"),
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
            // Inline hunk-selectable diff list (flattened sections with left selection gutter, `P4-03`, `P4-AT-16`)
            .child(
                v_flex()
                    .id("platinum-git-diff-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(hunks.is_empty(), |el| {
                        el.child(
                            div()
                                .px_3()
                                .py_6()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    "Working tree clean — no unstaged hunks in this repository.",
                                ),
                        )
                    })
                    .children(hunks.into_iter().enumerate().map(|(hunk_idx, hunk)| {
                        let rid = selected_repo.clone();
                        let key = rid
                            .as_ref()
                            .map(|r| format!("{}::{hunk_idx}", r.as_str()))
                            .unwrap_or_default();
                        let checked = selected_hunks.contains(&key);
                        let ctrl_toggle = self.controller.clone();
                        let ctrl_open_h = self.controller.clone();
                        let rid_open = rid.clone();
                        let path_open = hunk.path.clone();
                        let (adds, dels) = count_hunk_lines(&hunk.patch);
                        let code_lines: Vec<String> = hunk
                            .patch
                            .lines()
                            .skip_while(|l| !l.starts_with("@@"))
                            .skip(1)
                            .map(ToString::to_string)
                            .collect();

                        let (start_old, start_new) = parse_hunk_line_starts(&hunk.header);
                        let numbered_lines = number_hunk_lines(&code_lines, start_old, start_new);

                        v_flex()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                h_flex()
                                    .min_h(px(d.row_height_px))
                                    .px(px(d.row_inset_x_px + 2.0))
                                    .py(px(d.row_inset_y_px))
                                    .gap_2()
                                    .items_center()
                                    .justify_between()
                                    .bg(if checked {
                                        theme.list_active
                                    } else {
                                        theme.sidebar
                                    })
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .flex_1()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                Checkbox::new(SharedString::from(format!(
                                                    "hunk-cb-{key}"
                                                )))
                                                .xsmall()
                                                .checked(checked)
                                                .label(hunk.path.clone())
                                                .on_click(move |_, _, cx| {
                                                    if let Some(ref r) = rid {
                                                        let r = r.clone();
                                                        ctrl_toggle.update(cx, |ctrl, cx| {
                                                            ctrl.toggle_hunk_selection(
                                                                &r, hunk_idx, cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_family(theme.mono_font_family.clone())
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(hunk.header.trim().to_string()),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .gap_1p5()
                                            .items_center()
                                            .text_xs()
                                            .font_family(theme.mono_font_family.clone())
                                            .child(
                                                div()
                                                    .text_color(theme.success)
                                                    .child(format!("+{adds}")),
                                            )
                                            .child(
                                                div()
                                                    .text_color(theme.danger)
                                                    .child(format!("-{dels}")),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "hunk-open-{hunk_idx}"
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .label("Open")
                                                .on_click(move |_, _, cx| {
                                                    if let Some(ref r) = rid_open {
                                                        let r = r.clone();
                                                        let p = path_open.clone();
                                                        ctrl_open_h.update(cx, |ctrl, cx| {
                                                            let _ = ctrl
                                                                .open_repo_file_in_files_view(
                                                                    &r, &p, cx,
                                                                );
                                                        });
                                                    }
                                                }),
                                            ),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .py_1()
                                    .bg(theme.background)
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .children(numbered_lines.into_iter().map(
                                        |(line_no, line)| {
                                            let (sign, body, is_add, is_del) =
                                                if let Some(rest) = line.strip_prefix('+') {
                                                    ("+", rest.to_string(), true, false)
                                                } else if let Some(rest) = line.strip_prefix('-') {
                                                    ("-", rest.to_string(), false, true)
                                                } else if let Some(rest) = line.strip_prefix(' ') {
                                                    (" ", rest.to_string(), false, false)
                                                } else {
                                                    (" ", line, false, false)
                                                };
                                            h_flex()
                                                .w_full()
                                                .px_2p5()
                                                .py_0p5()
                                                .gap_2()
                                                .items_start()
                                                .when(is_add, |d| {
                                                    d.bg(theme.success.opacity(0.13))
                                                        .text_color(theme.foreground)
                                                })
                                                .when(is_del, |d| {
                                                    d.bg(theme.danger.opacity(0.13))
                                                        .text_color(theme.foreground)
                                                })
                                                .when(!is_add && !is_del, |d| {
                                                    d.text_color(theme.muted_foreground)
                                                })
                                                .child(
                                                    div()
                                                        .w(rems(2.4))
                                                        .flex_shrink_0()
                                                        .text_right()
                                                        .text_color(
                                                            theme.muted_foreground.opacity(0.65),
                                                        )
                                                        .child(line_no),
                                                )
                                                .child(
                                                    div()
                                                        .w(rems(0.9))
                                                        .flex_shrink_0()
                                                        .text_center()
                                                        .text_color(if is_add {
                                                            theme.success
                                                        } else if is_del {
                                                            theme.danger
                                                        } else {
                                                            theme.muted_foreground.opacity(0.4)
                                                        })
                                                        .child(sign),
                                                )
                                                .child(div().min_w_0().flex_1().child(body))
                                        },
                                    )),
                            )
                    })),
            )
            // Single clear Commit bar supporting BOTH selected hunks AND selected whole files (`P3-AT-24`)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(div().flex_1().child(Input::new(&self.commit_input).small()))
                    .child({
                        let has_files = selected_file_count > 0;
                        let has_hunks = selected_hunk_count > 0;
                        let label = if has_files && !has_hunks {
                            if selected_file_count == 1 {
                                "Commit 1 file".to_string()
                            } else {
                                format!("Commit {selected_file_count} files")
                            }
                        } else if selected_hunk_count == 1 {
                            "Commit 1 hunk".to_string()
                        } else {
                            format!("Commit {selected_hunk_count} hunks")
                        };
                        Button::new("platinum-git-commit-confirm")
                            .primary()
                            .xsmall()
                            .icon(IconName::GitCommitHorizontal)
                            .disabled(!has_files && !has_hunks)
                            .label(label)
                            .on_click(move |_, _, cx| {
                                if let Some(ref rid) = selected_repo_for_commit {
                                    let rid = rid.clone();
                                    ctrl_commit.update(cx, |ctrl, cx| {
                                        let msg = if ctrl.commit_message.trim().is_empty() {
                                            "Selected changes commit".to_string()
                                        } else {
                                            ctrl.commit_message.clone()
                                        };
                                        if has_files && !has_hunks {
                                            let _ =
                                                ctrl.commit_selected_files_direct(&rid, msg, cx);
                                        } else {
                                            let _ =
                                                ctrl.commit_selected_hunks_direct(&rid, msg, cx);
                                        }
                                    });
                                }
                            })
                    }),
            )
            .when(!reviews.is_empty(), |el| {
                let notes_expanded = self.review_notes_expanded;
                let this_notes = cx.entity();
                el.child(
                    v_flex()
                        .px_3()
                        .py_1p5()
                        .gap_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            h_flex().items_center().justify_between().child(
                                Button::new("platinum-git-toggle-notes")
                                    .xsmall()
                                    .ghost()
                                    .icon(if notes_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .label(format!("Review notes ({})", reviews.len()))
                                    .on_click(move |_, _, cx| {
                                        this_notes.update(cx, |v, cx| {
                                            v.review_notes_expanded = !v.review_notes_expanded;
                                            cx.notify();
                                        });
                                    }),
                            ),
                        )
                        .when(notes_expanded, |col| {
                            col.children(reviews.into_iter().map(|draft| {
                                let ctrl_reanchor = self.controller.clone();
                                let draft_id = draft.draft_id.clone();
                                h_flex()
                                    .min_h(px(d.row_height_px))
                                    .px(px(d.row_inset_x_px))
                                    .py(px(d.row_inset_y_px))
                                    .border_b_1()
                                    .border_color(theme.border)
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
                                                    .child(format!(
                                                        "{}:{}",
                                                        draft.path, draft.line
                                                    )),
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
                                                        .child("Line moved"),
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
                            }))
                        }),
                )
            })
    }
}

fn count_hunk_lines(patch: &str) -> (usize, usize) {
    let mut adds = 0;
    let mut dels = 0;
    for line in patch.lines().skip_while(|l| !l.starts_with("@@")).skip(1) {
        if line.starts_with('+') {
            adds += 1;
        } else if line.starts_with('-') {
            dels += 1;
        }
    }
    (adds, dels)
}

fn parse_hunk_line_starts(header: &str) -> (usize, usize) {
    // Parse standard unified diff header `@@ -old_start[,count] +new_start[,count] @@`.
    let mut old_start = 1usize;
    let mut new_start = 1usize;
    for tok in header.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('-')
            && let Some(n) = rest.split(',').next().and_then(|s| s.parse::<usize>().ok())
        {
            old_start = n;
        } else if let Some(rest) = tok.strip_prefix('+')
            && let Some(n) = rest.split(',').next().and_then(|s| s.parse::<usize>().ok())
        {
            new_start = n;
        }
    }
    (old_start, new_start)
}

fn number_hunk_lines(
    lines: &[String],
    start_old: usize,
    start_new: usize,
) -> Vec<(String, String)> {
    let mut old_ln = start_old;
    let mut new_ln = start_new;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if line.starts_with('+') {
            out.push((new_ln.to_string(), line.clone()));
            new_ln += 1;
        } else if line.starts_with('-') {
            out.push((old_ln.to_string(), line.clone()));
            old_ln += 1;
        } else {
            out.push((new_ln.to_string(), line.clone()));
            old_ln += 1;
            new_ln += 1;
        }
    }
    out
}
