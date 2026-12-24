use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, App, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _, Window, div, img,
    prelude::FluentBuilder as _, px, relative, rems,
};
use platinum_core::file_context::{FileContextMode, FileLineRange, FileRootDomain, RootId};
use platinum_core::ids::EnvironmentId;
use platinum_theorem::files::{
    ConflictResolution, DEFAULT_DIR_LIST_LIMIT, DeleteMode, DocumentKey, FileContentKind,
    OpenDocument,
};

use crate::controller::{DesktopController, FILES_PANEL_MIN_WIDTH};
use crate::icons::{AppIcon, app_icon_name, icon_for_filename};

#[derive(Debug, Clone, PartialEq, Eq)]
enum InlineFileOp {
    NewFile,
    NewFolder,
    Rename { from_rel: String },
    Duplicate { from_rel: String },
}

/// Native multi-root file explorer, syntax-highlighted `Editor`, honest binary/image
/// previewer, guarded save/conflict resolver, and thread context attacher (`P3-07`, `P3-08`).
pub struct FilesView {
    controller: Entity<DesktopController>,
    editor_state: Entity<EditorState>,
    search_input: Entity<InputState>,
    op_input: Entity<InputState>,
    active_op: Option<InlineFileOp>,
    synced_doc: Option<(DocumentKey, u64)>,
    suppress_editor_sync: bool,
    _subscriptions: Vec<Subscription>,
}

impl FilesView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor_state = cx.new(|cx| EditorState::new(window, cx).searchable(true));
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Quick open or search…"));
        let op_input = cx.new(|cx| InputState::new(window, cx).placeholder("path/to/file.rs"));

        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());

        let ctrl_for_edit = controller.clone();
        let editor_sub = cx.subscribe_in(
            &editor_state,
            window,
            move |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) && !this.suppress_editor_sync {
                    let val = state.read(cx).value().to_string();
                    ctrl_for_edit.update(cx, |ctrl, cx| {
                        ctrl.edit_active_document(val, cx);
                    });
                    if let Some(key) = ctrl_for_edit.read(cx).active_document_key.clone()
                        && let Some(rev) = ctrl_for_edit
                            .read(cx)
                            .files
                            .document(&key)
                            .map(|d| d.doc_revision)
                    {
                        this.synced_doc = Some((key, rev));
                    }
                }
            },
        );

        let ctrl_for_search = controller.clone();
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            move |_this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let query = state.read(cx).value().to_string();
                    ctrl_for_search.update(cx, |ctrl, cx| {
                        ctrl.run_files_search(query, cx);
                    });
                }
            },
        );

        let ctrl_for_op = controller.clone();
        let op_sub = cx.subscribe_in(
            &op_input,
            window,
            move |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let entered = state.read(cx).value().trim().to_string();
                    this.commit_inline_op(entered, &ctrl_for_op, cx);
                }
            },
        );

        Self {
            controller,
            editor_state,
            search_input,
            op_input,
            active_op: None,
            synced_doc: None,
            suppress_editor_sync: false,
            _subscriptions: vec![ctrl_sub, editor_sub, search_sub, op_sub],
        }
    }

    fn commit_inline_op(
        &mut self,
        entered: String,
        ctrl_entity: &Entity<DesktopController>,
        cx: &mut Context<Self>,
    ) {
        let Some(op) = self.active_op.take() else {
            return;
        };
        if entered.is_empty() {
            cx.notify();
            return;
        }
        ctrl_entity.update(cx, |ctrl, cx| match op {
            InlineFileOp::NewFile => {
                let _ = ctrl.create_file_in_active_root(&entered, "", cx);
            }
            InlineFileOp::NewFolder => {
                let _ = ctrl.create_dir_in_active_root(&entered, cx);
            }
            InlineFileOp::Rename { from_rel } => {
                let _ = ctrl.rename_in_active_root(&from_rel, &entered, cx);
            }
            InlineFileOp::Duplicate { from_rel } => {
                let _ = ctrl.duplicate_in_active_root(&from_rel, &entered, cx);
            }
        });
        cx.notify();
    }

    fn sync_editor_from_document(
        &mut self,
        doc: &OpenDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let desired = (doc.key.clone(), doc.doc_revision);
        if self.synced_doc.as_ref() == Some(&desired) {
            return;
        }
        let lang = language_for_path(&doc.key.relative_path);
        let text = doc.working_text.clone();
        self.suppress_editor_sync = true;
        self.editor_state.update(cx, |state, cx| {
            state.set_highlighter(lang, cx);
            state.set_value(text, window, cx);
        });
        self.suppress_editor_sync = false;
        self.synced_doc = Some(desired);
    }

    fn selected_line_range(&self, cx: &App) -> Option<FileLineRange> {
        let state = self.editor_state.read(cx);
        let range = state.selected_range();
        if range.is_empty() {
            return None;
        }
        let val = state.value();
        let bytes = val.as_bytes();
        let start = range.start.min(bytes.len());
        let end = range.end.min(bytes.len());
        let start_line = bytes[..start].iter().filter(|&&b| b == b'\n').count() as u32 + 1;
        let end_line = bytes[..end].iter().filter(|&&b| b == b'\n').count() as u32 + 1;
        Some(FileLineRange {
            start_line,
            end_line: end_line.max(start_line),
        })
    }

    fn open_native_folder_picker(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add Folder to Platinum".into()),
        });
        let ctrl_entity = self.controller.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let label = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Folder")
                    .to_string();
                cx.update(|cx| {
                    ctrl_entity.update(cx, |ctrl, cx| {
                        ctrl.admit_file_root(
                            EnvironmentId::new("local"),
                            FileRootDomain::PersonalFolder,
                            label,
                            path,
                            false,
                            cx,
                        );
                    });
                });
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dir_entries(
        &self,
        root_id: &RootId,
        rel_dir: &str,
        depth: usize,
        show_hidden: bool,
        expanded: &std::collections::BTreeSet<(RootId, String)>,
        active_key: Option<&DocumentKey>,
        cx: &Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let Ok(listing) =
            ctrl.files
                .list_dir(root_id, rel_dir, show_hidden, DEFAULT_DIR_LIST_LIMIT)
        else {
            return Vec::new();
        };

        let mut rows = Vec::new();
        for entry in listing.entries {
            let rid = root_id.clone();
            let rel = entry.relative_path.clone();
            let pad_left = px(8.0 + (depth as f32) * 12.0);
            if entry.is_dir {
                let is_open = expanded.contains(&(rid.clone(), rel.clone()));
                let ctrl_toggle = self.controller.clone();
                let rid_click = rid.clone();
                let rel_click = rel.clone();
                rows.push(
                    h_flex()
                        .id(SharedString::from(format!(
                            "file-dir-{}-{}",
                            rid.as_str(),
                            rel
                        )))
                        .w_full()
                        .pl(pad_left)
                        .pr_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            ctrl_toggle.update(cx, |ctrl, cx| {
                                ctrl.toggle_file_dir_expanded(
                                    rid_click.clone(),
                                    rel_click.clone(),
                                    cx,
                                );
                            });
                        })
                        .child(
                            Icon::new(app_icon_name(if is_open {
                                AppIcon::ChevronDown
                            } else {
                                AppIcon::ChevronRight
                            }))
                            .xsmall()
                            .text_color(theme.muted_foreground),
                        )
                        .child(
                            Icon::new(app_icon_name(if is_open {
                                AppIcon::FolderOpen
                            } else {
                                AppIcon::Folder
                            }))
                            .xsmall()
                            .text_color(theme.muted_foreground),
                        )
                        .child(div().text_xs().truncate().child(entry.name))
                        .into_any_element(),
                );
                if is_open && depth < 6 {
                    rows.extend(self.render_dir_entries(
                        &rid,
                        &rel,
                        depth + 1,
                        show_hidden,
                        expanded,
                        active_key,
                        cx,
                    ));
                }
            } else {
                let is_selected =
                    active_key.is_some_and(|k| k.root_id == rid && k.relative_path == rel);
                let is_dirty = ctrl
                    .files
                    .document(&DocumentKey::new(rid.clone(), &rel))
                    .is_some_and(|d| d.dirty);
                let ctrl_open = self.controller.clone();
                let rid_click = rid.clone();
                let rel_click = rel.clone();
                let file_icon = icon_for_filename(&entry.name);
                rows.push(
                    h_flex()
                        .id(SharedString::from(format!(
                            "file-item-{}-{}",
                            rid.as_str(),
                            rel
                        )))
                        .w_full()
                        .pl(pad_left + px(14.0))
                        .pr_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .justify_between()
                        .rounded_sm()
                        .cursor_pointer()
                        .when(is_selected, |el| el.bg(theme.list_active))
                        .when(!is_selected, |el| el.hover(|s| s.bg(theme.list_hover)))
                        .on_click(move |_, _, cx| {
                            ctrl_open.update(cx, |ctrl, cx| {
                                let _ = ctrl.open_file_in_editor(&rid_click, &rel_click, cx);
                            });
                        })
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(app_icon_name(file_icon))
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                )
                                .child(div().text_xs().truncate().child(entry.name)),
                        )
                        .when(is_dirty, |el| {
                            el.child(div().size(px(6.0)).rounded_full().bg(theme.warning))
                        })
                        .into_any_element(),
                );
            }
        }
        rows
    }
}

impl Render for FilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active_doc_snapshot = {
            let ctrl = self.controller.read(cx);
            ctrl.active_document_key
                .as_ref()
                .and_then(|k| ctrl.files.document(k))
                .cloned()
        };
        if let Some(ref doc) = active_doc_snapshot {
            self.sync_editor_from_document(doc, window, cx);
        }

        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let roots: Vec<_> = ctrl
            .files
            .catalog
            .active_roots()
            .into_iter()
            .cloned()
            .collect();
        let active_root_id = ctrl
            .active_file_root
            .clone()
            .or_else(|| roots.first().map(|r| r.root_id.clone()));
        let active_root = active_root_id
            .as_ref()
            .and_then(|rid| ctrl.files.catalog.root(rid))
            .cloned();
        let active_doc_key = ctrl.active_document_key.clone();
        let active_preview = ctrl.active_file_preview.clone();
        let show_hidden = ctrl.files_show_hidden;
        let expanded = ctrl.expanded_file_dirs.clone();
        let search_query = ctrl.files_search_query.clone();
        let search_content_mode = ctrl.files_search_content_mode;
        let search_outcome = ctrl.files_search_outcome.clone();
        let files_err = ctrl.files_last_error.clone();
        let has_active_thread = ctrl.active_thread.is_some();

        let ctrl_hidden = self.controller.clone();
        let ctrl_close = self.controller.clone();
        let ctrl_search_mode = self.controller.clone();
        let ctrl_save = self.controller.clone();
        let ctrl_refresh = self.controller.clone();
        let this_picker = cx.entity();
        let this_new_file = cx.entity();
        let this_new_dir = cx.entity();
        let this_cancel_op = cx.entity();
        let this_commit_op = cx.entity();

        let tree_rows = if let Some(ref rid) = active_root_id {
            self.render_dir_entries(
                rid,
                "",
                0,
                show_hidden,
                &expanded,
                active_doc_key.as_ref(),
                cx,
            )
        } else {
            Vec::new()
        };

        let stacked = self
            .controller
            .read(cx)
            .side_panels(window.viewport_size().width, window.rem_size())
            .is_some_and(|panels| panels.stacked);
        v_flex()
            .id("platinum-files-panel")
            .map(|el| if stacked { el.w_full() } else { el.w(px(690.0)) })
            .min_w(FILES_PANEL_MIN_WIDTH)
            .h_full()
            .min_h_0()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            // Compact multi-root header bar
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
                            .children(roots.iter().map(|r| {
                                let is_sel = active_root_id.as_ref() == Some(&r.root_id);
                                let c = self.controller.clone();
                                let rid = r.root_id.clone();
                                Button::new(SharedString::from(format!("file-root-{}", r.root_id.as_str())))
                                    .xsmall()
                                    .when(is_sel, |b| b.secondary())
                                    .when(!is_sel, |b| b.ghost())
                                    .label(format!("{} · {}", r.label, r.domain.label()))
                                    .on_click(move |_, _, cx| {
                                        c.update(cx, |ctrl, cx| ctrl.select_file_root(rid.clone(), cx));
                                    })
                            }))
                            .child(
                                Button::new("platinum-files-add-folder")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Plus))
                                    .accessibility_label("Add folder")
                                    .tooltip("Add personal folder")
                                    .on_click(move |_, _, cx| {
                                        this_picker.update(cx, |v, cx| v.open_native_folder_picker(cx));
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .when_some(active_root, |el, root| {
                                let c_forget = self.controller.clone();
                                let rid = root.root_id;
                                el.child(
                                    Button::new("platinum-files-forget-root")
                                        .xsmall()
                                        .ghost()
                                        .icon(app_icon_name(AppIcon::Trash))
                                        .accessibility_label("Remove folder from Platinum")
                                        .tooltip("Forget folder (keeps files on disk)")
                                        .on_click(move |_, _, cx| {
                                            c_forget.update(cx, |ctrl, cx| {
                                                ctrl.forget_file_root(&rid, cx);
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("platinum-files-toggle-hidden")
                                    .xsmall()
                                    .when(show_hidden, |b| b.secondary())
                                    .when(!show_hidden, |b| b.ghost())
                                    .icon(IconName::Eye)
                                    .accessibility_label("Show hidden files")
                                    .tooltip(if show_hidden {
                                        "Hide dotfiles"
                                    } else {
                                        "Show dotfiles"
                                    })
                                    .on_click(move |_, _, cx| {
                                        ctrl_hidden.update(cx, |ctrl, cx| {
                                            ctrl.files_show_hidden = !ctrl.files_show_hidden;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-files-refresh")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Refresh))
                                    .accessibility_label("Refresh files")
                                    .tooltip("Sync disk changes")
                                    .on_click(move |_, _, cx| {
                                        ctrl_refresh.update(cx, |ctrl, cx| {
                                            ctrl.drain_file_watch_events(cx);
                                            if let Some(ref key) = ctrl.active_document_key.clone() {
                                                ctrl.files.recheck_open_document(key);
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new("platinum-files-close")
                                    .xsmall()
                                    .ghost()
                                    .icon(app_icon_name(AppIcon::Close))
                                    .accessibility_label("Close Files")
                                    .on_click(move |_, _, cx| {
                                        ctrl_close.update(cx, |ctrl, cx| {
                                            ctrl.files_panel_open = false;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    ),
            )
            // Bounded quick-open & content search bar
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_1p5()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.search_input).xsmall().cleanable(true)),
                    )
                    .child(
                        Button::new("platinum-files-search-mode")
                            .xsmall()
                            .when(search_content_mode, |b| b.secondary())
                            .when(!search_content_mode, |b| b.ghost())
                            .label(if search_content_mode { "Content" } else { "Names" })
                            .on_click(move |_, _, cx| {
                                ctrl_search_mode.update(cx, |ctrl, cx| {
                                    ctrl.files_search_content_mode =
                                        !ctrl.files_search_content_mode;
                                    let q = ctrl.files_search_query.clone();
                                    ctrl.run_files_search(q, cx);
                                });
                            }),
                    ),
            )
            // Inline New File / New Folder / Rename / Duplicate bar when active
            .when_some(self.active_op.clone(), |el, op| {
                let op_label = match op {
                    InlineFileOp::NewFile => "New file path",
                    InlineFileOp::NewFolder => "New folder path",
                    InlineFileOp::Rename { .. } => "Rename to",
                    InlineFileOp::Duplicate { .. } => "Duplicate to",
                };
                let op_input_for_submit = self.op_input.clone();
                let ctrl_for_submit = self.controller.clone();
                el.child(
                    h_flex()
                        .px_3()
                        .py_1p5()
                        .gap_1p5()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(op_label),
                        )
                        .child(div().flex_1().child(Input::new(&self.op_input).xsmall()))
                        .child(
                            Button::new("platinum-files-op-confirm")
                                .xsmall()
                                .primary()
                                .label("Apply")
                                .on_click(move |_, _, cx| {
                                    let entered =
                                        op_input_for_submit.read(cx).value().trim().to_string();
                                    this_commit_op.update(cx, |v, cx| {
                                        v.commit_inline_op(entered, &ctrl_for_submit, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("platinum-files-op-cancel")
                                .xsmall()
                                .ghost()
                                .icon(app_icon_name(AppIcon::Close))
                                .on_click(move |_, _, cx| {
                                    this_cancel_op.update(cx, |v, cx| {
                                        v.active_op = None;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
            })
            .when_some(files_err, |el, msg| {
                el.child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_xs()
                        .bg(theme.danger.opacity(0.12))
                        .text_color(theme.danger)
                        .child(msg),
                )
            })
            // Split body: Left file tree / search hits | Right editor / preview
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    // Left tree or search results column
                    .child(
                        v_flex()
                            .w(px(168.0))
                            .flex_shrink_0()
                            .h_full()
                            .min_h_0()
                            .border_r_1()
                            .border_color(theme.border)
                            .bg(theme.sidebar)
                            .child(
                                h_flex()
                                    .px_2()
                                    .py_1()
                                    .gap_1()
                                    .items_center()
                                    .justify_between()
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_medium()
                                            .text_color(theme.muted_foreground)
                                            .child(if !search_query.trim().is_empty() {
                                                format!("{} matches", search_outcome.matches.len())
                                            } else {
                                                "Explorer".to_string()
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_0p5()
                                            .child(
                                                Button::new("platinum-files-new-file")
                                                    .xsmall()
                                                    .ghost()
                                                    .icon(app_icon_name(AppIcon::FileGeneric))
                                                    .tooltip("New file")
                                                    .on_click(move |_, window, cx| {
                                                        this_new_file.update(cx, |v, cx| {
                                                            v.active_op = Some(InlineFileOp::NewFile);
                                                            v.op_input.update(cx, |s, cx| {
                                                                s.set_value("", window, cx);
                                                            });
                                                            cx.notify();
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new("platinum-files-new-dir")
                                                    .xsmall()
                                                    .ghost()
                                                    .icon(app_icon_name(AppIcon::Folder))
                                                    .tooltip("New folder")
                                                    .on_click(move |_, window, cx| {
                                                        this_new_dir.update(cx, |v, cx| {
                                                            v.active_op =
                                                                Some(InlineFileOp::NewFolder);
                                                            v.op_input.update(cx, |s, cx| {
                                                                s.set_value("", window, cx);
                                                            });
                                                            cx.notify();
                                                        });
                                                    }),
                                            ),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .id("platinum-files-tree-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_1()
                                    .gap_0p5()
                                    .when(!search_query.trim().is_empty(), |el| {
                                        el.children(search_outcome.matches.iter().enumerate().map(
                                            |(ix, m)| {
                                                let c = self.controller.clone();
                                                let rid = m.root_id.clone();
                                                let rel = m.relative_path.clone();
                                                v_flex()
                                                    .id(SharedString::from(format!("file-hit-{ix}")))
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme.list_hover))
                                                    .on_click(move |_, _, cx| {
                                                        c.update(cx, |ctrl, cx| {
                                                            let _ = ctrl.open_file_in_editor(
                                                                &rid, &rel, cx,
                                                            );
                                                        });
                                                    })
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .truncate()
                                                            .child(m.relative_path.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(10.0))
                                                            .text_color(theme.muted_foreground)
                                                            .truncate()
                                                            .child(format!(
                                                                "{} · {}{}",
                                                                m.domain.label(),
                                                                m.root_id.as_str(),
                                                                m.line_number
                                                                    .map(|l| format!(":{l}"))
                                                                    .unwrap_or_default()
                                                            )),
                                                    )
                                            },
                                        ))
                                    })
                                    .when(search_query.trim().is_empty(), |el| {
                                        el.when(roots.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .p_3()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("Add a project or folder to browse files."),
                                            )
                                        })
                                        .children(tree_rows)
                                    }),
                            ),
                    )
                    // Right syntax-highlighted editor / image / binary / oversized pane
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .min_h_0()
                            .when_some(active_doc_snapshot, |el, doc| {
                                let rid = doc.key.root_id.clone();
                                let rel = doc.key.relative_path.clone();
                                let is_dirty = doc.dirty;
                                let pending_conflict = doc.pending_conflict.clone();
                                let c_attach_pin = self.controller.clone();
                                let c_attach_live = self.controller.clone();
                                let c_attach_range = self.controller.clone();
                                let rid_pin = rid.clone();
                                let rel_pin = rel.clone();
                                let rid_live = rid.clone();
                                let rel_live = rel.clone();
                                let rid_range = rid.clone();
                                let rel_range = rel.clone();
                                let sel_range = self.selected_line_range(cx);

                                let c_finder = self.controller.clone();
                                let c_open_sys = self.controller.clone();
                                let c_trash = self.controller.clone();
                                let rid_act = rid;
                                let rel_act = rel;
                                let this_ren = cx.entity();
                                let this_dup = cx.entity();
                                let op_in_ren = self.op_input.clone();
                                let op_in_dup = self.op_input.clone();

                                el.child(
                                    h_flex()
                                        .px_3()
                                        .py_1p5()
                                        .gap_2()
                                        .items_center()
                                        .justify_between()
                                        .border_b_1()
                                        .border_color(theme.border)
                                        .bg(theme.sidebar)
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_medium()
                                                        .truncate()
                                                        .child(doc.key.relative_path.clone()),
                                                )
                                                .when(is_dirty, |el| {
                                                    el.child(
                                                        div()
                                                            .size(px(6.0))
                                                            .rounded_full()
                                                            .bg(theme.warning),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .text_size(px(10.0))
                                                        .text_color(theme.muted_foreground)
                                                        .child(format!("r{}", doc.doc_revision)),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .flex_shrink_0()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    Button::new("platinum-files-save")
                                                        .xsmall()
                                                        .when(is_dirty, |b| b.primary())
                                                        .when(!is_dirty, |b| b.ghost())
                                                        .label("Save")
                                                        .on_click(move |_, _, cx| {
                                                            ctrl_save.update(cx, |ctrl, cx| {
                                                                let _ = ctrl.save_active_document(cx);
                                                            });
                                                        }),
                                                )
                                                .when(has_active_thread, |el| {
                                                    el.child(
                                                        Button::new("platinum-files-attach")
                                                            .xsmall()
                                                            .ghost()
                                                            .label("Attach")
                                                            .icon(app_icon_name(AppIcon::Attach))
                                                            .dropdown_menu_with_anchor(
                                                                Anchor::TopRight,
                                                                move |menu, _, _| {
                                                                    let cp = c_attach_pin.clone();
                                                                    let rp = rid_pin.clone();
                                                                    let pp = rel_pin.clone();
                                                                    let cl = c_attach_live.clone();
                                                                    let rl = rid_live.clone();
                                                                    let pl = rel_live.clone();
                                                                    let cr = c_attach_range.clone();
                                                                    let rr = rid_range.clone();
                                                                    let pr = rel_range.clone();
                                                                    let sr = sel_range;
                                                                    menu.item(
                                                                        PopupMenuItem::new(
                                                                            "Pinned snapshot",
                                                                        )
                                                                        .on_click(move |_, _, cx| {
                                                                            cp.update(cx, |ctrl, cx| {
                                                                                let _ = ctrl.attach_file_to_active_thread(
                                                                                    &rp,
                                                                                    &pp,
                                                                                    FileContextMode::PinnedSnapshot,
                                                                                    None,
                                                                                    cx,
                                                                                );
                                                                            });
                                                                        }),
                                                                    )
                                                                    .item(
                                                                        PopupMenuItem::new(
                                                                            "Live reference",
                                                                        )
                                                                        .on_click(move |_, _, cx| {
                                                                            cl.update(cx, |ctrl, cx| {
                                                                                let _ = ctrl.attach_file_to_active_thread(
                                                                                    &rl,
                                                                                    &pl,
                                                                                    FileContextMode::LiveReference,
                                                                                    None,
                                                                                    cx,
                                                                                );
                                                                            });
                                                                        }),
                                                                    )
                                                                    .item(
                                                                        PopupMenuItem::new(
                                                                            if let Some(r) = sr {
                                                                                format!(
                                                                                    "Selected lines ({}-{})",
                                                                                    r.start_line,
                                                                                    r.end_line
                                                                                )
                                                                            } else {
                                                                                "Attach lines 1-20"
                                                                                    .to_string()
                                                                            },
                                                                        )
                                                                        .on_click(move |_, _, cx| {
                                                                            let range = sr.unwrap_or(
                                                                                FileLineRange {
                                                                                    start_line: 1,
                                                                                    end_line: 20,
                                                                                },
                                                                            );
                                                                            cr.update(cx, |ctrl, cx| {
                                                                                let _ = ctrl.attach_file_to_active_thread(
                                                                                    &rr,
                                                                                    &pr,
                                                                                    FileContextMode::SelectedRange,
                                                                                    Some(range),
                                                                                    cx,
                                                                                );
                                                                            });
                                                                        }),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                })
                                                .child(
                                                    Button::new("platinum-files-actions")
                                                        .xsmall()
                                                        .ghost()
                                                        .icon(IconName::Ellipsis)
                                                        .accessibility_label("File actions")
                                                        .dropdown_menu_with_anchor(
                                                            Anchor::TopRight,
                                                            move |menu, _, _| {
                                                                let rel_copy = rel_act.clone();
                                                                let rel_r = rel_act.clone();
                                                                let rel_d = rel_act.clone();
                                                                let rel_f = rel_act.clone();
                                                                let rid_f = rid_act.clone();
                                                                let rel_o = rel_act.clone();
                                                                let rid_o = rid_act.clone();
                                                                let rel_t = rel_act.clone();
                                                                let cf = c_finder.clone();
                                                                let co = c_open_sys.clone();
                                                                let ct = c_trash.clone();
                                                                let tr = this_ren.clone();
                                                                let td = this_dup.clone();
                                                                let oir = op_in_ren.clone();
                                                                let oid = op_in_dup.clone();
                                                                menu.item(
                                                                    PopupMenuItem::new("Rename…")
                                                                        .on_click(
                                                                            move |_, window, cx| {
                                                                                let cur = rel_r.clone();
                                                                                oir.update(
                                                                                    cx,
                                                                                    |s, cx| {
                                                                                        s.set_value(
                                                                                            cur.clone(),
                                                                                            window,
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                                tr.update(
                                                                                    cx,
                                                                                    |v, cx| {
                                                                                        v.active_op = Some(InlineFileOp::Rename { from_rel: cur });
                                                                                        cx.notify();
                                                                                    },
                                                                                );
                                                                            },
                                                                        ),
                                                                )
                                                                .item(
                                                                    PopupMenuItem::new(
                                                                        "Duplicate…",
                                                                    )
                                                                    .on_click(
                                                                        move |_, window, cx| {
                                                                            let cur = rel_d.clone();
                                                                            let suggested =
                                                                                format!("{cur}.copy");
                                                                            oid.update(
                                                                                cx,
                                                                                |s, cx| {
                                                                                    s.set_value(
                                                                                        suggested,
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            );
                                                                            td.update(cx, |v, cx| {
                                                                                v.active_op = Some(InlineFileOp::Duplicate { from_rel: cur });
                                                                                cx.notify();
                                                                            });
                                                                        },
                                                                    ),
                                                                )
                                                                .item(
                                                                    PopupMenuItem::new("Copy path")
                                                                        .on_click(move |_, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    rel_copy.clone(),
                                                                                ),
                                                                            );
                                                                        }),
                                                                )
                                                                .separator()
                                                                .item(
                                                                    PopupMenuItem::new(
                                                                        "Reveal in Finder",
                                                                    )
                                                                    .on_click(move |_, _, cx| {
                                                                        cf.update(cx, |ctrl, cx| {
                                                                            let _ = ctrl.reveal_local_file_in_finder(&rid_f, &rel_f, cx);
                                                                        });
                                                                    }),
                                                                )
                                                                .item(
                                                                    PopupMenuItem::new(
                                                                        "Open with default app",
                                                                    )
                                                                    .on_click(move |_, _, cx| {
                                                                        co.update(cx, |ctrl, cx| {
                                                                            let _ = ctrl.open_local_file_with_system(&rid_o, &rel_o, cx);
                                                                        });
                                                                    }),
                                                                )
                                                                .separator()
                                                                .item(
                                                                    PopupMenuItem::new(
                                                                        "Move to Trash",
                                                                    )
                                                                    .danger()
                                                                    .on_click(move |_, _, cx| {
                                                                        ct.update(cx, |ctrl, cx| {
                                                                            let _ = ctrl.delete_in_active_root(
                                                                                &rel_t,
                                                                                DeleteMode::Trash,
                                                                                false,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }),
                                                                )
                                                            },
                                                        ),
                                                ),
                                        ),
                                )
                                .when(pending_conflict.is_some(), |el| {
                                    let c_disk = self.controller.clone();
                                    let c_auth = self.controller.clone();
                                    el.child(
                                        h_flex()
                                            .px_3()
                                            .py_2()
                                            .gap_2()
                                            .items_center()
                                            .justify_between()
                                            .bg(theme.warning.opacity(0.14))
                                            .border_b_1()
                                            .border_color(theme.warning)
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .child("File changed on disk while you have unsaved edits."),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_1()
                                                    .child(
                                                        Button::new("platinum-files-keep-disk")
                                                            .xsmall()
                                                            .ghost()
                                                            .label("Load disk")
                                                            .on_click(move |_, _, cx| {
                                                                c_disk.update(cx, |ctrl, cx| {
                                                                    let _ = ctrl.reconcile_active_document(
                                                                        ConflictResolution::KeepDisk,
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                    .child(
                                                        Button::new("platinum-files-keep-mine")
                                                            .xsmall()
                                                            .primary()
                                                            .label("Save over")
                                                            .on_click(move |_, _, cx| {
                                                                c_auth.update(cx, |ctrl, cx| {
                                                                    let _ = ctrl.reconcile_active_document(
                                                                        ConflictResolution::KeepAuthority,
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    ),
                                            ),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .size_full()
                                        .child(
                                            Editor::new(&self.editor_state)
                                                .bordered(false)
                                                .h(relative(1.0)),
                                        ),
                                )
                            })
                            .when_some(
                                if active_doc_key.is_none() {
                                    active_preview.as_ref()
                                } else {
                                    None
                                },
                                |el, (key, kind)| {
                                    el.child(render_non_text_preview(
                                        key,
                                        kind,
                                        self.controller.clone(),
                                        cx,
                                    ))
                                },
                            )
                            .when(
                                active_doc_key.is_none() && active_preview.is_none(),
                                |el| {
                                    el.child(
                                        v_flex()
                                            .flex_1()
                                            .items_center()
                                            .justify_center()
                                            .p_6()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("Select a file to inspect or edit."),
                                            ),
                                    )
                                },
                            ),
                    ),
            )
            .test_support()
    }
}

fn render_non_text_preview(
    key: &DocumentKey,
    kind: &FileContentKind,
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let rid = key.root_id.clone();
    let rel = key.relative_path.clone();
    let c_finder = controller.clone();
    let rid_f = rid.clone();
    let rel_f = rel.clone();

    v_flex()
        .flex_1()
        .p_4()
        .gap_3()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(div().text_sm().font_medium().child(key.relative_path.clone()))
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("platinum-preview-finder")
                                .xsmall()
                                .ghost()
                                .label("Reveal in Finder")
                                .on_click(move |_, _, cx| {
                                    c_finder.update(cx, |ctrl, cx| {
                                        let _ =
                                            ctrl.reveal_local_file_in_finder(&rid_f, &rel_f, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("platinum-preview-open-sys")
                                .xsmall()
                                .secondary()
                                .label("Open with app")
                                .on_click(move |_, _, cx| {
                                    controller.update(cx, |ctrl, cx| {
                                        let _ =
                                            ctrl.open_local_file_with_system(&rid, &rel, cx);
                                    });
                                }),
                        ),
                ),
        )
        .child(match kind {
            FileContentKind::Image {
                path,
                format,
                size_bytes,
            } => v_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Image ({format}) · {size_bytes} bytes")),
                )
                .child(
                    img(PathBuf::from(path))
                        .max_w(rems(28.0))
                        .max_h(rems(24.0))
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border),
                )
                .into_any_element(),
            FileContentKind::Binary { size_bytes } => div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "Binary file ({size_bytes} bytes). Open externally or attach as a file reference."
                ))
                .into_any_element(),
            FileContentKind::Oversized {
                actual_bytes,
                limit_bytes,
            } => div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.warning)
                .bg(theme.warning.opacity(0.08))
                .text_xs()
                .child(format!(
                    "File is {actual_bytes} bytes (exceeds bounded inline editor limit of {limit_bytes} bytes)."
                ))
                .into_any_element(),
            FileContentKind::Text { .. } => div().into_any_element(),
        })
}

fn language_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "rs" => "rust",
        "ts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "json" => "json",
        "toml" => "toml",
        "md" | "markdown" => "markdown",
        "py" => "python",
        "sh" | "bash" | "zsh" => "bash",
        "yml" | "yaml" => "yaml",
        "sql" => "sql",
        "html" | "htm" => "html",
        "css" => "css",
        "c" | "h" => "c",
        "cc" | "cpp" | "hpp" => "cpp",
        "go" => "go",
        "swift" => "swift",
        _ => "plaintext",
    }
}
