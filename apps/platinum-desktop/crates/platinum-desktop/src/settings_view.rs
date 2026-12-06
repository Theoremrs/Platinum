use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::setting::{
    SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings, SettingsState,
};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::theme::try_parse_color;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Axis, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rems,
};
use platinum_core::appearance::{AppearanceMode, DensityTier};
use platinum_core::parity::layer1_parity_inventory;
use platinum_core::settings::SettingScope;
use serde_json::json;

use crate::controller::{
    ActiveSurface, DesktopController, ThemePresetSpec, builtin_theme_presets, setting_display_name,
};

/// Focused Settings & Appearance surface built with GPUI Kit `Settings`.
///
/// Key refinements:
/// - Single focused navigation context (left work sidebar collapses while in
///   Settings; clean `← Back` returns directly to active work).
/// - Localized settings failure UX: compact unsaved-change indicator in the
///   header carries across pages without a giant red banner hijacking Appearance,
///   while the affected setting shows clear human-readable recovery inline.
/// - Simplified Theme Picker with real mini-UI visual preview swatches: clicking
///   any theme previews it live; a single Apply / Cancel bar commits or reverts.
/// - Engineering/protocol diagnostics live cleanly on the `Diagnostics` page.
pub struct SettingsView {
    controller: Entity<DesktopController>,
    settings_state: Entity<SettingsState>,
    theme_json_input: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(
        controller: Entity<DesktopController>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings_state = cx.new(|cx| SettingsState::new(window, cx));
        let theme_json_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 6)
                .placeholder("Paste theme JSON to import…")
        });
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());
        let json_sub = cx.subscribe(&theme_json_input, |_, _, _: &InputEvent, cx| cx.notify());

        Self {
            controller,
            settings_state,
            theme_json_input,
            _subscriptions: vec![ctrl_sub, json_sub],
        }
    }

    pub fn select_page(&self, page_ix: usize, cx: &mut Context<Self>) {
        self.settings_state.update(cx, |state, cx| {
            state.set_selected_index(
                SelectIndex {
                    page_ix,
                    group_ix: None,
                },
                cx,
            );
        });
    }

    fn build_pages(&self, cx: &mut Context<Self>) -> Vec<SettingPage> {
        let ctrl_ref = self.controller.clone();
        let ctrl_read = self.controller.read(cx);
        let active_theme_name = ctrl_read.appearance.active().theme_name.clone();
        let active_mode = ctrl_read.appearance.active().mode;
        let is_previewing = ctrl_read.appearance.is_previewing();
        let parity_count = layer1_parity_inventory().len();
        let migration_summary = ctrl_read
            .migration_outcome
            .as_ref()
            .map(|r| {
                format!(
                    "Migrated ({} untouched legacy file(s) preserved)",
                    r.receipt.preserved_legacy_hashes.len()
                )
            })
            .unwrap_or_else(|| "Fresh Platinum profile (no legacy migration needed)".to_string());

        let env_summaries: Vec<(String, String, String, u64, String)> = ctrl_read
            .environments
            .values()
            .map(|e| {
                let audit = e.client.audit_snapshot();
                (
                    e.label.clone(),
                    e.base_url.clone(),
                    audit.classification,
                    audit.mcp_chat_calls + audit.retired_runtime_calls,
                    format!(
                        "{} · {}",
                        e.selected_account.as_str(),
                        e.selected_model.as_str()
                    ),
                )
            })
            .collect();
        let env_summaries_diag = env_summaries.clone();

        let repos = ctrl_read.workspace_repos.clone();
        let bulk_report = ctrl_read.last_bulk_report.clone();
        let theme_json_state = self.theme_json_input.clone();
        let last_import = ctrl_read.last_import_outcome.clone();
        let failed_send_on_enter = ctrl_read
            .settings
            .failed_writes()
            .values()
            .find(|f| f.key == "composer.send_on_enter")
            .cloned();

        let send_enter_desc = if let Some(ref f) = failed_send_on_enter {
            format!(
                "Could not save for {} ({}). Use Retry above when ready.",
                f.scope.display_label(),
                f.error_message
            )
        } else {
            "Enter sends when not composing IME input; Shift+Enter inserts a newline.".to_string()
        };

        vec![
            SettingPage::new("General")
                .default_open(true)
                .icon(IconName::Settings2)
                .groups(vec![
                    SettingGroup::new().title("Workspace Behavior").items(vec![
                        SettingItem::new(
                            "Send on Enter",
                            SettingField::switch(
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| {
                                        let ctrl = c.read(cx);
                                        let scope = ctrl.settings.active_scope();
                                        ctrl.settings
                                            .resolve_effective(scope, "composer.send_on_enter")
                                            .value
                                            .as_bool()
                                            .unwrap_or(true)
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: bool, cx: &mut App| {
                                        c.update(cx, |ctrl, cx| {
                                            let _ = ctrl.write_setting_value(
                                                "composer.send_on_enter",
                                                json!(val),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(true),
                        )
                        .description(send_enter_desc),
                        SettingItem::new(
                            "Confirm Thread Delete",
                            SettingField::switch(
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| {
                                        let ctrl = c.read(cx);
                                        let scope = ctrl.settings.active_scope();
                                        ctrl.settings
                                            .resolve_effective(scope, "threads.confirm_delete")
                                            .value
                                            .as_bool()
                                            .unwrap_or(true)
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: bool, cx: &mut App| {
                                        c.update(cx, |ctrl, cx| {
                                            let _ = ctrl.write_setting_value(
                                                "threads.confirm_delete",
                                                json!(val),
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )
                            .default_value(true),
                        )
                        .description("Require confirmation before permanent thread deletion."),
                        SettingItem::new(
                            "Sync to Connected Environments",
                            SettingField::render({
                                let c = ctrl_ref.clone();
                                let report = bulk_report;
                                move |_, _, cx| {
                                    let c_bulk = c.clone();
                                    let theme = cx.theme();
                                    v_flex()
                                        .gap_1p5()
                                        .child(
                                            Button::new("platinum-settings-bulk-apply")
                                                .outline()
                                                .xsmall()
                                                .label("Apply Send on Enter to all environments")
                                                .on_click(move |_, _, cx| {
                                                    c_bulk.update(cx, |ctrl, cx| {
                                                        let val = ctrl
                                                            .settings
                                                            .resolve_effective(
                                                                ctrl.settings.active_scope(),
                                                                "composer.send_on_enter",
                                                            )
                                                            .value;
                                                        ctrl.write_setting_all_environments(
                                                            "composer.send_on_enter",
                                                            val,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                        )
                                        .when_some(report.clone(), |el, r| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!(
                                                        "Updated {} environment(s), {} failed",
                                                        r.succeeded.len(),
                                                        r.failed.len()
                                                    )),
                                            )
                                        })
                                }
                            }),
                        )
                        .description(
                            "Applies the current setting explicitly across every connected environment.",
                        ),
                    ]),
                ]),
            SettingPage::new("Appearance")
                .icon(IconName::Palette)
                .groups(vec![
                    SettingGroup::new().title("Theme").items(vec![
                        SettingItem::new(
                            "Choose Theme",
                            SettingField::render({
                                let c = ctrl_ref.clone();
                                let current_name = active_theme_name;
                                move |_, _, cx| {
                                    let theme = cx.theme();
                                    let c_commit = c.clone();
                                    let c_cancel = c.clone();
                                    let c_reset = c.clone();
                                    v_flex()
                                        .w_full()
                                        .gap_3()
                                        .child(
                                            h_flex().gap_3().flex_wrap().children(
                                                builtin_theme_presets().into_iter().map(|preset| {
                                                    let is_selected = current_name == preset.id;
                                                    let c_prev = c.clone();
                                                    let preset_click = preset.clone();
                                                    // Single clean interaction: click card to preview live!
                                                    Button::new(SharedString::from(format!(
                                                        "theme-preview-{}",
                                                        preset.id
                                                    )))
                                                    .ghost()
                                                    .p_0()
                                                    .h_auto()
                                                    .on_click(move |_, window, cx| {
                                                        let p = preset_click.clone();
                                                        c_prev.update(cx, |ctrl, cx| {
                                                            let _ = ctrl.apply_theme_preset(
                                                                &p,
                                                                true,
                                                                Some(window),
                                                                cx,
                                                            );
                                                        });
                                                    })
                                                    .child(render_theme_swatch_card(
                                                        &preset,
                                                        is_selected,
                                                        cx,
                                                    ))
                                                }),
                                            ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    h_flex()
                                                        .gap_2()
                                                        .items_center()
                                                        .when(is_previewing, |row| {
                                                            row.child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(theme.muted_foreground)
                                                                    .child(format!(
                                                                        "Previewing {current_name}"
                                                                    )),
                                                            )
                                                            .child(
                                                                Button::new(
                                                                    "platinum-theme-commit-preview",
                                                                )
                                                                .primary()
                                                                .xsmall()
                                                                .icon(IconName::Check)
                                                                .label("Apply theme")
                                                                .on_click(move |_, window, cx| {
                                                                    c_commit.update(
                                                                        cx,
                                                                        |ctrl, cx| {
                                                                            let _ = ctrl
                                                                                .commit_theme_preview(
                                                                                    Some(window),
                                                                                    cx,
                                                                                );
                                                                        },
                                                                    );
                                                                }),
                                                            )
                                                            .child(
                                                                Button::new(
                                                                    "platinum-theme-cancel-preview",
                                                                )
                                                                .outline()
                                                                .xsmall()
                                                                .label("Cancel")
                                                                .on_click(move |_, window, cx| {
                                                                    c_cancel.update(
                                                                        cx,
                                                                        |ctrl, cx| {
                                                                            ctrl.cancel_theme_preview(
                                                                                Some(window),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                }),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    Button::new("platinum-theme-reset")
                                                        .ghost()
                                                        .xsmall()
                                                        .icon(IconName::RotateCcw)
                                                        .label("Reset default")
                                                        .on_click(move |_, window, cx| {
                                                            c_reset.update(cx, |ctrl, cx| {
                                                                let _ = ctrl
                                                                    .reset_appearance_to_defaults(
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                            });
                                                        }),
                                                ),
                                        )
                                }
                            }),
                        )
                        .layout(Axis::Vertical)
                        .description(
                            "Click any swatch to preview live without disturbing drafts or running sessions, then Apply or Cancel.",
                        ),
                        SettingItem::new(
                            "Mode",
                            SettingField::dropdown(
                                vec![
                                    ("dark".into(), "Dark".into()),
                                    ("light".into(), "Light".into()),
                                    ("system".into(), "Match System".into()),
                                ],
                                move |_| match active_mode {
                                    AppearanceMode::Dark => "dark".into(),
                                    AppearanceMode::Light => "light".into(),
                                    AppearanceMode::System => "system".into(),
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: SharedString, cx: &mut App| {
                                        let mode = match val.as_str() {
                                            "light" => AppearanceMode::Light,
                                            "system" => AppearanceMode::System,
                                            _ => AppearanceMode::Dark,
                                        };
                                        c.update(cx, |ctrl, cx| {
                                            let _ = ctrl.set_theme_mode(mode, None, cx);
                                        });
                                    }
                                },
                            ),
                        )
                        .description("Follow macOS appearance or choose Light or Dark directly."),
                    ]),
                    SettingGroup::new().title("Typography & Spacing").items(vec![
                        SettingItem::new(
                            "Density",
                            SettingField::dropdown(
                                vec![
                                    ("compact".into(), "Compact".into()),
                                    ("standard".into(), "Standard".into()),
                                    ("comfortable".into(), "Comfortable".into()),
                                ],
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| match c.read(cx).appearance.active().density {
                                        DensityTier::Compact => "compact".into(),
                                        DensityTier::Standard => "standard".into(),
                                        DensityTier::Comfortable => "comfortable".into(),
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: SharedString, cx: &mut App| {
                                        let density = match val.as_str() {
                                            "compact" => DensityTier::Compact,
                                            "comfortable" => DensityTier::Comfortable,
                                            _ => DensityTier::Standard,
                                        };
                                        c.update(cx, |ctrl, cx| {
                                            let _ = ctrl.set_density(density, None, cx);
                                        });
                                    }
                                },
                            ),
                        )
                        .description("Control spacing and corner radius."),
                        SettingItem::new(
                            "Text Size",
                            SettingField::dropdown(
                                vec![
                                    ("13".into(), "13 px".into()),
                                    ("14".into(), "14 px".into()),
                                    ("15".into(), "15 px".into()),
                                    ("16".into(), "16 px".into()),
                                    ("18".into(), "18 px".into()),
                                ],
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| {
                                        SharedString::from(format!(
                                            "{}",
                                            c.read(cx).appearance.active().font_size_px as i32
                                        ))
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: SharedString, cx: &mut App| {
                                        if let Ok(size) = val.as_str().parse::<f32>() {
                                            c.update(cx, |ctrl, cx| {
                                                let _ = ctrl.set_font_size(size, None, cx);
                                            });
                                        }
                                    }
                                },
                            ),
                        )
                        .description("Base interface text scale."),
                    ]),
                    SettingGroup::new().title("Custom Theme JSON").items(vec![
                        SettingItem::new(
                            "Import / Export",
                            SettingField::render({
                                let c = ctrl_ref.clone();
                                let json_state = theme_json_state;
                                let import_outcome = last_import;
                                move |_, _, cx| {
                                    let c_import = c.clone();
                                    let c_export = c.clone();
                                    let state_import = json_state.clone();
                                    let state_export = json_state.clone();
                                    let theme = cx.theme();
                                    v_flex()
                                        .w_full()
                                        .gap_2()
                                        .child(Textarea::new(&json_state).bordered(true))
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .child(
                                                    Button::new("platinum-theme-import")
                                                        .primary()
                                                        .xsmall()
                                                        .icon(IconName::Upload)
                                                        .label("Import JSON")
                                                        .on_click(move |_, window, cx| {
                                                            let raw = state_import
                                                                .read(cx)
                                                                .value()
                                                                .to_string();
                                                            c_import.update(cx, |ctrl, cx| {
                                                                if let Err(err) = ctrl
                                                                    .import_theme_json(
                                                                        &raw,
                                                                        Some(window),
                                                                        cx,
                                                                    )
                                                                {
                                                                    ctrl.last_error =
                                                                        Some(err.to_string());
                                                                    cx.notify();
                                                                }
                                                            });
                                                        }),
                                                )
                                                .child(
                                                    Button::new("platinum-theme-export")
                                                        .outline()
                                                        .xsmall()
                                                        .icon(IconName::Download)
                                                        .label("Export current")
                                                        .on_click(move |_, window, cx| {
                                                            let exported = c_export
                                                                .read(cx)
                                                                .export_theme_json()
                                                                .unwrap_or_default();
                                                            state_export.update(cx, |s, cx| {
                                                                s.set_value(exported, window, cx);
                                                            });
                                                        }),
                                                ),
                                        )
                                        .when_some(import_outcome.clone(), |el, out| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!(
                                                        "Applied: [{}] · Preserved extra keys: [{}]",
                                                        out.rendered_semantic_keys.join(", "),
                                                        out.preserved_unsupported_keys.join(", ")
                                                    )),
                                            )
                                        })
                                }
                            }),
                        )
                        .layout(Axis::Vertical),
                    ]),
                ]),
            SettingPage::new("Connections")
                .icon(IconName::Server)
                .groups(vec![
                    SettingGroup::new()
                        .title("Connected Environments")
                        .items(vec![
                            SettingItem::new(
                                "Saved Connections",
                                SettingField::render(move |_, _, cx| {
                                    let theme = cx.theme();
                                    v_flex()
                                        .w_full()
                                        .gap_2()
                                        .when(env_summaries.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("No environments connected."),
                                            )
                                        })
                                        .children(env_summaries.iter().cloned().map(
                                            |(label, _, _, _, acct)| {
                                                h_flex()
                                                    .p_2p5()
                                                    .rounded_md()
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .bg(theme.secondary)
                                                    .justify_between()
                                                    .items_center()
                                                    .child(
                                                        v_flex()
                                                            .gap_0p5()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_semibold()
                                                                    .child(label),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child(acct),
                                                            ),
                                                    )
                                                    .child(
                                                        Tag::success()
                                                            .outline()
                                                            .xsmall()
                                                            .child("Connected"),
                                                    )
                                            },
                                        ))
                                }),
                            )
                            .layout(Axis::Vertical),
                        ]),
                ]),
            SettingPage::new("Repositories")
                .icon(IconName::GitBranch)
                .groups(vec![
                    SettingGroup::new()
                        .title("Workspace Repositories")
                        .items(vec![
                            SettingItem::new(
                                "Tracked Roots",
                                SettingField::render({
                                    let c = ctrl_ref;
                                    move |_, _, cx| {
                                        let theme = cx.theme();
                                        v_flex()
                                            .w_full()
                                            .gap_1p5()
                                            .when(repos.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("No repositories attached."),
                                                )
                                            })
                                            .children(repos.iter().cloned().map(|repo| {
                                                let c_rm = c.clone();
                                                let rid = repo.repository_id.clone();
                                                h_flex()
                                                    .p_2()
                                                    .rounded_md()
                                                    .border_1()
                                                    .border_color(theme.border)
                                                    .bg(theme.secondary)
                                                    .justify_between()
                                                    .items_center()
                                                    .child(
                                                        h_flex()
                                                            .gap_2()
                                                            .items_center()
                                                            .child(
                                                                Icon::new(IconName::Folder)
                                                                    .xsmall(),
                                                            )
                                                            .child(
                                                                v_flex()
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_semibold()
                                                                            .child(repo.label),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(
                                                                                theme
                                                                                    .muted_foreground,
                                                                            )
                                                                            .child(
                                                                                repo.path
                                                                                    .display()
                                                                                    .to_string(),
                                                                            ),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "repo-unreg-{}",
                                                            repo.repository_id.as_str()
                                                        )))
                                                        .ghost()
                                                        .xsmall()
                                                        .label("Remove")
                                                        .on_click(move |_, _, cx| {
                                                            let r = rid.clone();
                                                            c_rm.update(cx, |ctrl, cx| {
                                                                ctrl.unregister_workspace_repo(
                                                                    &r, cx,
                                                                );
                                                            });
                                                        }),
                                                    )
                                            }))
                                    }
                                }),
                            )
                            .layout(Axis::Vertical)
                            .description(
                                "Removing a repository unregisters it from Platinum without deleting files on disk.",
                            ),
                        ]),
                ]),
            SettingPage::new("Keybindings")
                .icon(IconName::Keyboard)
                .groups(vec![
                    SettingGroup::new()
                        .title("Shortcuts")
                        .items(vec![
                            SettingItem::new(
                                "Keyboard Reference",
                                SettingField::render(move |_, _, cx| {
                                    let theme = cx.theme();
                                    let bindings = [
                                        ("⌘K", "Command Palette"),
                                        ("⌘N", "New Thread"),
                                        ("⌘L", "Focus Composer"),
                                        ("⌘B", "Toggle Sidebar"),
                                        ("⌘J", "Toggle Terminal"),
                                        ("⌘D", "Toggle Code Review"),
                                        ("⇧⌘E", "Devices & Runtimes"),
                                        ("⌘,", "Settings"),
                                        ("⇧⌘H", "Home"),
                                        ("⇧⌘T", "Switch Light / Dark"),
                                        ("Esc", "Close Overlay / Stop Run"),
                                    ];
                                    v_flex().w_full().gap_1().children(bindings.into_iter().map(
                                        |(key, desc)| {
                                            h_flex()
                                                .py_1()
                                                .justify_between()
                                                .items_center()
                                                .border_b_1()
                                                .border_color(theme.border)
                                                .child(div().text_xs().child(desc))
                                                .child(Kbd::label(key))
                                        },
                                    ))
                                }),
                            )
                            .layout(Axis::Vertical),
                        ]),
                ]),
            SettingPage::new("Diagnostics")
                .icon(IconName::Info)
                .groups(vec![
                    SettingGroup::new().title("Transport & Storage Inspection").items(vec![
                        SettingItem::new(
                            "Protocol Binding Audit",
                            SettingField::render(move |_, _, cx| {
                                let theme = cx.theme();
                                v_flex().w_full().gap_1p5().children(
                                    env_summaries_diag.iter().cloned().map(
                                        |(label, url, class, legacy, _)| {
                                            h_flex()
                                                .p_2()
                                                .rounded_md()
                                                .border_1()
                                                .border_color(theme.border)
                                                .justify_between()
                                                .items_center()
                                                .child(
                                                    v_flex()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_medium()
                                                                .child(label),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(url),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1()
                                                        .child(
                                                            Tag::secondary()
                                                                .xsmall()
                                                                .child(class),
                                                        )
                                                        .child(
                                                            Tag::secondary()
                                                                .xsmall()
                                                                .child(format!("legacy: {legacy}")),
                                                        ),
                                                )
                                        },
                                    ),
                                )
                            }),
                        )
                        .layout(Axis::Vertical),
                        SettingItem::new(
                            "Profile Migration",
                            SettingField::render(move |_, _, _| {
                                div().text_xs().child(migration_summary.clone())
                            }),
                        ),
                        SettingItem::new(
                            "Parity Coverage",
                            SettingField::render(move |_, _, _| {
                                div().text_xs().child(format!(
                                    "{parity_count} workspace capabilities tracked."
                                ))
                            }),
                        ),
                    ]),
                ]),
        ]
    }
}

/// Visual mini-UI swatch card showing the preset's actual sidebar, canvas, surface,
/// border, and accent colors instead of prose descriptions.
fn render_theme_swatch_card(
    preset: &ThemePresetSpec,
    is_selected: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let bg = try_parse_color(preset.preview_bg).unwrap_or(theme.background);
    let sb = try_parse_color(preset.preview_sidebar).unwrap_or(theme.sidebar);
    let surf = try_parse_color(preset.preview_surface).unwrap_or(theme.secondary);
    let accent = try_parse_color(preset.preview_accent).unwrap_or(theme.primary);
    let border = try_parse_color(preset.preview_border).unwrap_or(theme.border);

    v_flex()
        .w(rems(11.5))
        .p_2()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(if is_selected {
            theme.primary
        } else {
            theme.border
        })
        .bg(theme.secondary)
        .child(
            // Mini UI wireframe preview
            h_flex()
                .w_full()
                .h(px(64.0))
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(bg)
                .overflow_hidden()
                .child(
                    // Mini sidebar
                    v_flex()
                        .w(px(34.0))
                        .h_full()
                        .p_1p5()
                        .gap_1()
                        .bg(sb)
                        .border_r_1()
                        .border_color(border)
                        .child(div().h(px(5.0)).w_full().rounded_sm().bg(accent))
                        .child(div().h(px(4.0)).w(px(20.0)).rounded_sm().bg(surf))
                        .child(div().h(px(4.0)).w(px(16.0)).rounded_sm().bg(surf)),
                )
                .child(
                    // Mini thread + composer area
                    v_flex()
                        .flex_1()
                        .h_full()
                        .p_2()
                        .justify_between()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().h(px(5.0)).w(px(54.0)).rounded_sm().bg(surf))
                                .child(div().h(px(4.0)).w(px(74.0)).rounded_sm().bg(border)),
                        )
                        .child(
                            h_flex()
                                .h(px(14.0))
                                .px_1p5()
                                .rounded_sm()
                                .border_1()
                                .border_color(border)
                                .bg(surf)
                                .items_center()
                                .justify_end()
                                .child(div().h(px(6.0)).w(px(14.0)).rounded_sm().bg(accent)),
                        ),
                ),
        )
        .child(
            h_flex()
                .px_1()
                .justify_between()
                .items_center()
                .child(div().text_xs().font_semibold().child(preset.label))
                .child(div().text_xs().text_color(theme.muted_foreground).child(
                    match preset.mode {
                        AppearanceMode::Dark => "Dark",
                        AppearanceMode::Light => "Light",
                        AppearanceMode::System => "Auto",
                    },
                )),
        )
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pages = self.build_pages(cx);
        let theme = cx.theme();
        let ctrl = self.controller.read(cx);
        let scope = ctrl.settings.active_scope().clone();
        let active_env = ctrl.active_environment.clone();
        let active_project = ctrl.active_project.clone();
        let failed_writes: Vec<_> = ctrl.settings.failed_writes().values().cloned().collect();

        let ctrl_back = self.controller.clone();
        let ctrl_scope_dev = self.controller.clone();
        let ctrl_scope_env = self.controller.clone();
        let ctrl_scope_proj = self.controller.clone();
        let env_for_btn = active_env.clone();
        let env_for_proj_btn = active_env;
        let proj_for_btn = active_project;

        v_flex()
            .id("platinum-settings-view")
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                // Focused Settings header: Back button + Scope selector + quiet unsaved-change pill
                h_flex()
                    .px_4()
                    .py_2p5()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("platinum-settings-close")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::ArrowLeft)
                                    .label("Back")
                                    .on_click(move |_, _, cx| {
                                        ctrl_back.update(cx, |ctrl, cx| {
                                            ctrl.active_surface = if ctrl.active_thread.is_some() {
                                                ActiveSurface::Thread
                                            } else {
                                                ActiveSurface::Home
                                            };
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(div().text_sm().font_semibold().child("Settings"))
                            .when_some(failed_writes.first().cloned(), |row, failed| {
                                // Compact localized unsaved-change pill instead of giant red banner!
                                let ctrl_retry = self.controller.clone();
                                let target_scope = failed.scope.clone();
                                let friendly_name = setting_display_name(&failed.key).to_string();
                                row.child(
                                    h_flex()
                                        .id("platinum-settings-failed-banner-0")
                                        .ml_2()
                                        .px_2p5()
                                        .py_1()
                                        .gap_2()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(theme.warning)
                                        .bg(theme.secondary)
                                        .items_center()
                                        .child(div().text_xs().text_color(theme.foreground).child(
                                            format!(
                                                "Unsaved: {friendly_name} ({})",
                                                failed.scope.display_label()
                                            ),
                                        ))
                                        .child(
                                            Button::new("platinum-settings-retry")
                                                .outline()
                                                .xsmall()
                                                .label("Retry")
                                                .on_click(move |_, _, cx| {
                                                    let scope = target_scope.clone();
                                                    ctrl_retry.update(cx, |ctrl, cx| {
                                                        let _ = ctrl
                                                            .retry_failed_setting_write(&scope, cx);
                                                    });
                                                }),
                                        ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .mr_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Saving to:"),
                            )
                            .child(
                                Button::new("platinum-scope-device")
                                    .xsmall()
                                    .label("This device")
                                    .when(matches!(scope, SettingScope::Device), |b| b.primary())
                                    .when(!matches!(scope, SettingScope::Device), |b| b.outline())
                                    .on_click(move |_, _, cx| {
                                        ctrl_scope_dev.update(cx, |ctrl, cx| {
                                            ctrl.set_settings_scope(SettingScope::Device, cx);
                                        });
                                    }),
                            )
                            .when_some(env_for_btn, |el, env_id| {
                                let is_env_scope =
                                    matches!(scope, SettingScope::Environment { .. });
                                el.child(
                                    Button::new("platinum-scope-environment")
                                        .xsmall()
                                        .label("Environment")
                                        .when(is_env_scope, |b| b.primary())
                                        .when(!is_env_scope, |b| b.outline())
                                        .on_click(move |_, _, cx| {
                                            let eid = env_id.clone();
                                            ctrl_scope_env.update(cx, |ctrl, cx| {
                                                ctrl.set_settings_scope(
                                                    SettingScope::Environment {
                                                        environment_id: eid,
                                                    },
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                            })
                            .when_some(
                                env_for_proj_btn.zip(proj_for_btn),
                                |el, (env_id, project_id)| {
                                    let is_proj_scope =
                                        matches!(scope, SettingScope::Project { .. });
                                    el.child(
                                        Button::new("platinum-scope-project")
                                            .xsmall()
                                            .label("Project")
                                            .when(is_proj_scope, |b| b.primary())
                                            .when(!is_proj_scope, |b| b.outline())
                                            .on_click(move |_, _, cx| {
                                                let (eid, pid) =
                                                    (env_id.clone(), project_id.clone());
                                                ctrl_scope_proj.update(cx, |ctrl, cx| {
                                                    ctrl.set_settings_scope(
                                                        SettingScope::Project {
                                                            environment_id: eid,
                                                            project_id: pid,
                                                        },
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                },
                            ),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Settings::new("platinum-settings-shell")
                        .state(&self.settings_state)
                        .with_group_variant(GroupBoxVariant::Outline)
                        .pages(pages),
                ),
            )
    }
}
