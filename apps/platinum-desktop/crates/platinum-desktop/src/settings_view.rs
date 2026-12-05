use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::setting::{
    SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings, SettingsState,
};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Axis, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, rems,
};
use platinum_core::appearance::{AppearanceMode, DensityTier};
use platinum_core::parity::layer1_parity_inventory;
use platinum_core::settings::SettingScope;
use serde_json::json;

use crate::controller::{ActiveSurface, DesktopController, builtin_theme_presets};

/// Complete T3-aligned Settings & Appearance surface built with GPUI Kit
/// `Settings`, `SettingPage`, `SettingGroup`, and `SettingItem`.
///
/// Enforces:
/// - Explicit scope switching (`This device` / `Environment` / `Project`) + inheritance visibility
/// - Failed-write retention with captured target scope and explicit `Retry` (`PTD-012`, `PTD-AT-04`)
/// - Explicit named-target bulk writes across environments with partial outcomes (`PTD-012`)
/// - Live Theme / Appearance gallery with Preview / Cancel / Commit / Reset & CSS/JSON import/export (`PTD-013`, `PTD-AT-05`)
/// - Environments, Multi-Repo registration, Keybindings reference, and Legacy Migration / Parity Ledger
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
                .placeholder("Paste theme JSON (unsupported web CSS keys are preserved verbatim)…")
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
        let is_previewing = ctrl_read.appearance.is_previewing();
        let parity_items = layer1_parity_inventory();
        let parity_count = parity_items.len();
        let migration_summary = ctrl_read
            .migration_outcome
            .as_ref()
            .map(|r| {
                format!(
                    "Migrated ({} untouched legacy file(s) hashed)",
                    r.receipt.preserved_legacy_hashes.len()
                )
            })
            .unwrap_or_else(|| {
                "Fresh Platinum Desktop profile (no legacy migration required)".to_string()
            });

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

        let repos = ctrl_read.workspace_repos.clone();
        let bulk_report = ctrl_read.last_bulk_report.clone();
        let theme_json_state = self.theme_json_input.clone();
        let last_import = ctrl_read.last_import_outcome.clone();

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
                        .description(
                            "Enter sends when not composing IME input; Shift+Enter inserts a newline.",
                        ),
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
                            "Bulk Environment Update",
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
                                                .label("Apply Send-on-Enter to all connected environments")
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
                                                        "Last bulk write: {} succeeded, {} failed",
                                                        r.succeeded.len(),
                                                        r.failed.len()
                                                    )),
                                            )
                                        })
                                }
                            }),
                        )
                        .description(
                            "Explicit named-target write across every connected environment, reporting partial outcomes.",
                        ),
                    ]),
                ]),
            SettingPage::new("Appearance")
                .icon(IconName::Palette)
                .groups(vec![
                    SettingGroup::new().title("Theme Presets (Live Preview & Commit)").items(vec![
                        SettingItem::new(
                            "Native Theme Gallery",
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
                                        .gap_2()
                                        .child(
                                            h_flex().gap_2().flex_wrap().children(
                                                builtin_theme_presets().into_iter().map(|preset| {
                                                    let is_active = current_name == preset.id;
                                                    let c_apply = c.clone();
                                                    let c_prev = c.clone();
                                                    let preset_apply = preset.clone();
                                                    let preset_prev = preset.clone();
                                                    v_flex()
                                                        .w(rems(14.5))
                                                        .p_3()
                                                        .gap_1p5()
                                                        .rounded_md()
                                                        .border_1()
                                                        .border_color(if is_active {
                                                            theme.primary
                                                        } else {
                                                            theme.border
                                                        })
                                                        .bg(theme.secondary)
                                                        .child(
                                                            h_flex()
                                                                .justify_between()
                                                                .items_center()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_semibold()
                                                                        .child(preset.label),
                                                                )
                                                                .child(
                                                                    Tag::secondary().xsmall().child(
                                                                        match preset.mode {
                                                                            AppearanceMode::Dark => {
                                                                                "Dark"
                                                                            }
                                                                            AppearanceMode::Light => {
                                                                                "Light"
                                                                            }
                                                                            AppearanceMode::System => {
                                                                                "System"
                                                                            }
                                                                        },
                                                                    ),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .child(preset.subtitle),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .gap_1()
                                                                .child(
                                                                    Button::new(SharedString::from(
                                                                        format!(
                                                                            "theme-apply-{}",
                                                                            preset.id
                                                                        ),
                                                                    ))
                                                                    .xsmall()
                                                                    .when(is_active, |b| b.primary())
                                                                    .when(!is_active, |b| b.outline())
                                                                    .label(if is_active {
                                                                        "Active"
                                                                    } else {
                                                                        "Apply"
                                                                    })
                                                                    .on_click(
                                                                        move |_, window, cx| {
                                                                            let p =
                                                                                preset_apply.clone();
                                                                            c_apply.update(
                                                                                cx,
                                                                                |ctrl, cx| {
                                                                                    let _ = ctrl
                                                                                        .apply_theme_preset(
                                                                                            &p,
                                                                                            false,
                                                                                            Some(
                                                                                                window,
                                                                                            ),
                                                                                            cx,
                                                                                        );
                                                                                },
                                                                            );
                                                                        },
                                                                    ),
                                                                )
                                                                .child(
                                                                    Button::new(SharedString::from(
                                                                        format!(
                                                                            "theme-preview-{}",
                                                                            preset.id
                                                                        ),
                                                                    ))
                                                                    .xsmall()
                                                                    .ghost()
                                                                    .label("Preview")
                                                                    .on_click(
                                                                        move |_, window, cx| {
                                                                            let p =
                                                                                preset_prev.clone();
                                                                            c_prev.update(
                                                                                cx,
                                                                                |ctrl, cx| {
                                                                                    let _ = ctrl
                                                                                        .apply_theme_preset(
                                                                                            &p,
                                                                                            true,
                                                                                            Some(
                                                                                                window,
                                                                                            ),
                                                                                            cx,
                                                                                        );
                                                                                },
                                                                            );
                                                                        },
                                                                    ),
                                                                ),
                                                        )
                                                }),
                                            ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .when(is_previewing, |row| {
                                                    row.child(
                                                        Button::new("platinum-theme-commit-preview")
                                                            .primary()
                                                            .xsmall()
                                                            .icon(IconName::Check)
                                                            .label("Commit preview")
                                                            .on_click(move |_, window, cx| {
                                                                c_commit.update(cx, |ctrl, cx| {
                                                                    let _ = ctrl.commit_theme_preview(
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                    .child(
                                                        Button::new("platinum-theme-cancel-preview")
                                                            .outline()
                                                            .xsmall()
                                                            .label("Cancel preview")
                                                            .on_click(move |_, window, cx| {
                                                                c_cancel.update(cx, |ctrl, cx| {
                                                                    ctrl.cancel_theme_preview(
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                })
                                                .child(
                                                    Button::new("platinum-theme-reset")
                                                        .ghost()
                                                        .xsmall()
                                                        .icon(IconName::RotateCcw)
                                                        .label("Reset defaults")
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
                            "Preview, commit, cancel, or reset native GPUI Kit themes live without losing drafts, selection, focus, or PTY sessions.",
                        ),
                    ]),
                    SettingGroup::new().title("Typography & Density").items(vec![
                        SettingItem::new(
                            "Dark Mode",
                            SettingField::switch(
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| {
                                        c.read(cx).appearance.active().mode == AppearanceMode::Dark
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |dark: bool, cx: &mut App| {
                                        let mode = if dark {
                                            AppearanceMode::Dark
                                        } else {
                                            AppearanceMode::Light
                                        };
                                        c.update(cx, |ctrl, cx| {
                                            let _ = ctrl.set_theme_mode(mode, None, cx);
                                        });
                                    }
                                },
                            )
                            .default_value(true),
                        )
                        .description("Quick toggle between Asciinema Dark and GitHub Sharp Light."),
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
                        .description("Adjust control corner radius and density."),
                        SettingItem::new(
                            "Base Font Size",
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
                        .description("Live application typography scale."),
                    ]),
                    SettingGroup::new().title("Theme JSON Import / Export").items(vec![
                        SettingItem::new(
                            "Theme Payload",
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
                                                        .label("Import theme JSON")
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
                                                        .label("Export current JSON")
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
                                                        "Rendered tokens: [{}] • Preserved unsupported web/CSS keys: [{}]",
                                                        out.rendered_semantic_keys.join(", "),
                                                        out.preserved_unsupported_keys.join(", ")
                                                    )),
                                            )
                                        })
                                }
                            }),
                        )
                        .layout(Axis::Vertical)
                        .description(
                            "Supported semantic tokens apply natively; unsupported CSS/web fields are preserved verbatim without claiming native rendering.",
                        ),
                    ]),
                ]),
            SettingPage::new("Environments & Accounts")
                .icon(IconName::Server)
                .groups(vec![
                    SettingGroup::new()
                        .title("Theorem Machines & Provider Accounts")
                        .items(vec![SettingItem::new(
                            "Connected Environments",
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
                                                .child("No Theorem environments connected."),
                                        )
                                    })
                                    .children(env_summaries.iter().cloned().map(
                                        |(label, url, class, legacy, acct)| {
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
                                                                .text_color(theme.muted_foreground)
                                                                .child(format!("{url} · {acct}")),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1()
                                                        .child(
                                                            Tag::info()
                                                                .outline()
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
                                    ))
                            }),
                        )
                        .layout(Axis::Vertical)]),
                ]),
            SettingPage::new("Projects & Repos")
                .icon(IconName::GitBranch)
                .groups(vec![
                    SettingGroup::new()
                        .title("Tracked Multi-Repository Roots")
                        .items(vec![SettingItem::new(
                            "Registered Repositories",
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
                                                    .child("No local repositories registered. Pass --workspace-root at launch."),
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
                                                        .child(Icon::new(IconName::Folder).xsmall())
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
                                                                            theme.muted_foreground,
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
                                                    .label("Unregister")
                                                    .on_click(move |_, _, cx| {
                                                        let r = rid.clone();
                                                        c_rm.update(cx, |ctrl, cx| {
                                                            ctrl.unregister_workspace_repo(&r, cx);
                                                        });
                                                    }),
                                                )
                                        }))
                                }
                            }),
                        )
                        .layout(Axis::Vertical)
                        .description(
                            "Unregistering a repository removes it from Platinum's sidebar without deleting files on disk (PTD-017).",
                        )]),
                ]),
            SettingPage::new("Keybindings")
                .icon(IconName::Keyboard)
                .groups(vec![
                    SettingGroup::new()
                        .title("Global Native macOS Shortcuts")
                        .items(vec![SettingItem::new(
                            "Keyboard Reference",
                            SettingField::render(move |_, _, cx| {
                                let theme = cx.theme();
                                let bindings = [
                                    ("⌘K", "Open Command Palette"),
                                    ("⌘N", "New Thread"),
                                    ("⌘L", "Focus Prompt Composer"),
                                    ("⌘B", "Toggle Left Sidebar"),
                                    ("⌘J", "Toggle Persistent Terminal Drawer"),
                                    ("⌘D", "Toggle Multi-Repo Git & Review Panel"),
                                    ("⌘,", "Open Settings & Appearance"),
                                    ("⇧⌘H", "Navigate to Home"),
                                    ("⇧⌘T", "Switch Light / Dark Theme Live"),
                                    ("Esc", "Close Palette / Stop Active Run"),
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
                        .layout(Axis::Vertical)]),
                ]),
            SettingPage::new("Migration & Parity")
                .icon(IconName::Info)
                .groups(vec![
                    SettingGroup::new().title("Layer 1 Status & Data Safety").items(vec![
                        SettingItem::new(
                            "Legacy Browser Profile",
                            SettingField::render(move |_, _, _| {
                                div().text_xs().child(migration_summary.clone())
                            }),
                        )
                        .description(
                            "Legacy Servo/frame browser data is never modified or deleted by Platinum Desktop.",
                        ),
                        SettingItem::new(
                            "T3 Layer 1 Parity Inventory",
                            SettingField::render(move |_, _, _| {
                                div().text_xs().child(format!(
                                    "{parity_count} T3 Code areas classified (Layer 2 Unity/Theo & Layer 3 Ladybird explicitly deferred)."
                                ))
                            }),
                        ),
                    ]),
                ]),
        ]
    }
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
                h_flex()
                    .px_4()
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
                            .child(div().text_sm().font_semibold().child("Settings"))
                            .child(Tag::secondary().xsmall().child(scope.display_label())),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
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
                            )
                            .child(
                                Button::new("platinum-settings-close")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::X)
                                    .label("Done")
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
                            ),
                    ),
            )
            .children(failed_writes.into_iter().enumerate().map(|(ix, failed)| {
                let ctrl_retry = self.controller.clone();
                let target_scope = failed.scope.clone();
                let btn_id = if ix == 0 {
                    SharedString::from("platinum-settings-retry")
                } else {
                    SharedString::from(format!("platinum-settings-retry-{ix}"))
                };
                h_flex()
                    .id(SharedString::from(format!(
                        "platinum-settings-failed-banner-{ix}"
                    )))
                    .px_4()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div().flex_1().min_w_0().child(
                            Alert::error(
                                SharedString::from(format!("platinum-settings-failed-alert-{ix}")),
                                format!(
                                    "Failed saving `{}` for {}: {}",
                                    failed.key,
                                    failed.scope.display_label(),
                                    failed.error_message
                                ),
                            )
                            .title("Setting write failed — target scope preserved"),
                        ),
                    )
                    .child(
                        div().flex_shrink_0().child(
                            Button::new(btn_id)
                                .primary()
                                .xsmall()
                                .icon(IconName::RefreshCw)
                                .label("Retry write")
                                .on_click(move |_, _, cx| {
                                    let scope = target_scope.clone();
                                    ctrl_retry.update(cx, |ctrl, cx| {
                                        if let Err(err) =
                                            ctrl.retry_failed_setting_write(&scope, cx)
                                        {
                                            ctrl.last_error = Some(err.to_string());
                                            cx.notify();
                                        }
                                    });
                                }),
                        ),
                    )
            }))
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
