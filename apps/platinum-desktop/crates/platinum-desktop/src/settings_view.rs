use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::setting::{
    SettingField, SettingGroup, SettingItem, SettingPage, Settings, SettingsState,
};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _,
};
use platinum_core::appearance::{AppearanceMode, DensityTier};
use platinum_core::parity::layer1_parity_inventory;
use platinum_core::settings::SettingScope;
use serde_json::json;

use crate::controller::{ActiveSurface, DesktopController};

/// Complete T3-aligned Settings & Appearance surface built with GPUI Kit
/// `Settings`, `SettingPage`, `SettingGroup`, and `SettingItem`.
///
/// Enforces:
/// - Explicit scope switching (`This device` / `Environment` / `Project`)
/// - Failed-write retention with captured target scope and explicit `Retry` (`PTD-012`, `PTD-AT-04`)
/// - Live Theme / Appearance updates & CSS/JSON import/export (`PTD-013`, `PTD-AT-05`)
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

    fn build_pages(&self, cx: &mut Context<Self>) -> Vec<SettingPage> {
        let ctrl_ref = self.controller.clone();
        let parity_count = layer1_parity_inventory().len();
        let migration_summary = self
            .controller
            .read(cx)
            .migration_outcome
            .as_ref()
            .map(|r| {
                format!(
                    "Migrated ({} untouched legacy file(s) hashed)",
                    r.receipt.preserved_legacy_hashes.len()
                )
            })
            .unwrap_or_else(|| "Fresh Platinum Desktop profile".to_string());

        let env_summaries: Vec<String> = self
            .controller
            .read(cx)
            .environments
            .values()
            .map(|e| {
                let audit = e.client.audit_snapshot();
                format!(
                    "{} ({}) — {} — paths: {}, mcp: {}, retired: {}",
                    e.label,
                    e.base_url,
                    audit.classification,
                    audit.source_paths.len(),
                    audit.mcp_chat_calls,
                    audit.retired_runtime_calls
                )
            })
            .collect();

        let theme_json_state = self.theme_json_input.clone();
        let last_import = self.controller.read(cx).last_import_outcome.clone();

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
                    ]),
                ]),
            SettingPage::new("Appearance")
                .icon(IconName::Sun)
                .groups(vec![
                    SettingGroup::new().title("Live Theme & Typography").items(vec![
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
                        .description(
                            "Applies live without dropping active drafts, selection, focus, or PTYs.",
                        ),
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
                                let c = ctrl_ref;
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
                        .description(
                            "Supported semantic tokens apply natively; unsupported CSS/web fields are preserved verbatim without claiming native rendering.",
                        ),
                    ]),
                ]),
            SettingPage::new("Environments")
                .icon(IconName::Layers)
                .groups(vec![
                    SettingGroup::new()
                        .title("Theorem Connections & Transport Audit")
                        .items(vec![SettingItem::new(
                            "Connected Environments",
                            SettingField::render(move |_, _, cx| {
                                let theme = cx.theme();
                                v_flex()
                                    .gap_1()
                                    .when(env_summaries.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("No Theorem environments connected."),
                                        )
                                    })
                                    .children(
                                        env_summaries
                                            .iter()
                                            .cloned()
                                            .map(|line| div().text_xs().child(line)),
                                    )
                            }),
                        )]),
                ]),
            SettingPage::new("Migration & Parity")
                .icon(IconName::Info)
                .groups(vec![
                    SettingGroup::new().title("Layer 1 Status").items(vec![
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
                                    "{parity_count} T3 Code areas classified (Layer 2 Unity/Theo & Layer 3 Ladybird deferred)."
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
