use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::accordion::Accordion;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::group_box::GroupBoxVariant;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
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
use platinum_core::ids::EnvironmentId;
use platinum_core::keybindings::format_chord_macos;
use platinum_core::parity::layer1_parity_inventory;
use platinum_core::settings::SettingScope;
use platinum_core::sources::{SourceConnectionSummary, SourceControlCommand};
use platinum_theorem::memory::ReviewQueueItem;
use serde_json::json;

use crate::controller::{
    DesktopController, ThemePresetSpec, builtin_theme_presets, setting_display_name,
};
use crate::icons::{AppIcon, app_icon_name};

/// The widest the settings form grows (page list plus its fields), so a wide window keeps each
/// label beside its value instead of spreading them across the screen.
pub const SETTINGS_FORM_MAX_WIDTH_PX: f32 = 960.0;

/// Page index of the Memory & Sources page inside [`SettingsView`].
pub const SOURCES_PAGE_IX: usize = 7;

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
/// - The form stops growing at [`SETTINGS_FORM_MAX_WIDTH_PX`] so labels stay beside their values,
///   and theme JSON import/export waits behind Appearance > Advanced.
pub struct SettingsView {
    controller: Entity<DesktopController>,
    settings_state: Entity<SettingsState>,
    theme_json_input: Entity<TextareaState>,
    kb_search_input: Entity<InputState>,
    kb_chord_input: Entity<InputState>,
    kb_editing_action: Option<String>,
    kb_error: Option<String>,
    conn_url_input: Entity<InputState>,
    /// Whether Appearance > Advanced shows the theme JSON importer.
    theme_json_open: bool,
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
        let kb_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter commands or shortcuts…"));
        let kb_chord_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Enter chord (e.g. cmd-shift-p)"));
        let conn_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://api.theorem.rs or http://127.0.0.1:8390")
        });
        let ctrl_sub = cx.observe(&controller, |_, _, cx| cx.notify());
        let json_sub = cx.subscribe(&theme_json_input, |_, _, _: &InputEvent, cx| cx.notify());
        let kb_search_sub = cx.subscribe(&kb_search_input, |_, _, _: &InputEvent, cx| cx.notify());
        let kb_chord_sub = cx.subscribe(&kb_chord_input, |_, _, _: &InputEvent, cx| cx.notify());
        let state_sub = cx.observe(&settings_state, |_, _, cx| cx.notify());

        Self {
            controller,
            settings_state,
            theme_json_input,
            kb_search_input,
            kb_chord_input,
            kb_editing_action: None,
            kb_error: None,
            conn_url_input,
            theme_json_open: false,
            _subscriptions: vec![ctrl_sub, json_sub, kb_search_sub, kb_chord_sub, state_sub],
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
        let density = ctrl_read.appearance.resolved_density();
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
            String::new()
        };
        let icon_family_label = ctrl_read.icons.active_family_label();
        let icon_attribution = ctrl_read.icons.attribution().to_string();
        let kb_query = self.kb_search_input.read(cx).value().to_string();
        let kb_entries = ctrl_read.keybindings.search(&kb_query);
        let kb_conflicts = ctrl_read.keybindings.conflicts();
        let kb_editing_action = self.kb_editing_action.clone();
        let kb_error = self.kb_error.clone();
        let kb_search_state = self.kb_search_input.clone();
        let kb_chord_state = self.kb_chord_input.clone();
        let conn_url_state = self.conn_url_input.clone();
        let sources_list: Vec<SourceConnectionSummary> =
            ctrl_read.sources.all_sources().cloned().collect();
        let review_items: Vec<ReviewQueueItem> = ctrl_read.memory_reviews.clone();
        let archive_summary = ctrl_read.last_archive_summary.clone();
        let archive_b64 = ctrl_read.last_archive_base64.clone();
        let this_view = cx.entity();
        let auth_state_label = format!("{:?}", ctrl_read.auth_state);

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
                        .layout(Axis::Vertical),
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
                        ),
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
                        ),
                        SettingItem::new(
                            "Interface Font Size",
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
                        ),
                        SettingItem::new(
                            "Code Font Size",
                            SettingField::dropdown(
                                vec![
                                    ("12".into(), "12 px".into()),
                                    ("13".into(), "13 px".into()),
                                    ("14".into(), "14 px".into()),
                                    ("15".into(), "15 px".into()),
                                    ("16".into(), "16 px".into()),
                                ],
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| {
                                        SharedString::from(format!(
                                            "{}",
                                            c.read(cx).appearance.active().mono_font_size_px as i32
                                        ))
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: SharedString, cx: &mut App| {
                                        if let Ok(size) = val.as_str().parse::<f32>() {
                                            c.update(cx, |ctrl, cx| {
                                                let _ = ctrl.set_code_font_size(size, None, cx);
                                            });
                                        }
                                    }
                                },
                            ),
                        ),
                        SettingItem::new(
                            "Terminal Font Size",
                            SettingField::dropdown(
                                vec![
                                    ("11".into(), "11 px".into()),
                                    ("12".into(), "12 px".into()),
                                    ("13".into(), "13 px".into()),
                                    ("14".into(), "14 px".into()),
                                    ("15".into(), "15 px".into()),
                                ],
                                {
                                    let c = ctrl_ref.clone();
                                    move |cx: &App| {
                                        SharedString::from(format!(
                                            "{}",
                                            c.read(cx).appearance.active().terminal_font_size_px
                                                as i32
                                        ))
                                    }
                                },
                                {
                                    let c = ctrl_ref.clone();
                                    move |val: SharedString, cx: &mut App| {
                                        if let Ok(size) = val.as_str().parse::<f32>() {
                                            c.update(cx, |ctrl, cx| {
                                                let _ = ctrl.set_terminal_font_size(size, None, cx);
                                            });
                                        }
                                    }
                                },
                            ),
                        ),
                        SettingItem::new(
                            "Icon Family",
                            SettingField::render(move |_, _, cx| {
                                v_flex()
                                    .gap_0p5()
                                    .child(div().text_xs().font_medium().child(icon_family_label.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(icon_attribution.clone()),
                                    )
                            }),
                        ),
                    ]),
                    SettingGroup::new().title("Advanced").items(vec![
                        SettingItem::new(
                            "Theme JSON",
                            SettingField::render({
                                let c = ctrl_ref.clone();
                                let json_state = theme_json_state;
                                let import_outcome = last_import;
                                let view = this_view.clone();
                                let open = self.theme_json_open;
                                move |_, _, cx| {
                                    let c_import = c.clone();
                                    let c_export = c.clone();
                                    let state_import = json_state.clone();
                                    let state_export = json_state.clone();
                                    let theme = cx.theme();
                                    let importer = v_flex()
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
                                        });
                                    let view = view.clone();
                                    Accordion::new("platinum-theme-advanced")
                                        .item(|item| {
                                            item.title("Import or export a theme as JSON")
                                                .open(open)
                                                .child(importer)
                                        })
                                        .on_toggle_click(move |open_items, _, cx| {
                                            view.update(cx, |view, cx| {
                                                view.theme_json_open = !open_items.is_empty();
                                                cx.notify();
                                            });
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
                        .title("Sign In / Add Connection")
                        .items(vec![
                            SettingItem::new(
                                "Connect Theorem Host",
                                SettingField::render({
                                    let c = ctrl_ref.clone();
                                    let url_s = conn_url_state;
                                    let auth_lbl = auth_state_label;
                                    move |_, _, cx| {
                                        let c_sign = c.clone();
                                        let c_cancel = c.clone();
                                        let url_click = url_s.clone();
                                        v_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .child(Input::new(&url_s).small()),
                                                    )
                                                    .child(
                                                        Button::new("platinum-settings-signin")
                                                            .primary()
                                                            .xsmall()
                                                            .label("Sign in")
                                                            .on_click(move |_, _, cx| {
                                                                let origin = url_click
                                                                    .read(cx)
                                                                    .value()
                                                                    .trim()
                                                                    .to_string();
                                                                if !origin.is_empty() {
                                                                    let ts = std::time::SystemTime::now()
                                                                        .duration_since(std::time::UNIX_EPOCH)
                                                                        .map_or(0, |d| d.as_millis());
                                                                    let id = format!("remote-{ts}");
                                                                    c_sign.update(cx, |ctrl, cx| {
                                                                        ctrl.start_device_auth_flow(
                                                                            EnvironmentId::new(id),
                                                                            "Theorem Host",
                                                                            origin,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }
                                                            }),
                                                    )
                                                    .child(
                                                        Button::new("platinum-settings-signin-cancel")
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Cancel")
                                                            .on_click(move |_, _, cx| {
                                                                c_cancel.update(cx, |ctrl, cx| {
                                                                    ctrl.cancel_device_auth_flow(cx);
                                                                });
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!("Auth status: {auth_lbl}")),
                                            )
                                    }
                                }),
                            )
                            .layout(Axis::Vertical),
                        ]),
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
                                                    .min_h(px(density.row_height_px))
                                                    .px(px(density.row_inset_x_px))
                                                    .py(px(density.row_inset_y_px))
                                                    .border_b_1()
                                                    .border_color(theme.border)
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
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .text_color(theme.success)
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
                                    let c = ctrl_ref.clone();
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
                                                    .min_h(px(density.row_height_px))
                                                    .px(px(density.row_inset_x_px))
                                                    .py(px(density.row_inset_y_px))
                                                    .border_b_1()
                                                    .border_color(theme.border)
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
                .icon(app_icon_name(AppIcon::Keyboard))
                .groups(vec![
                    SettingGroup::new()
                        .title("Shortcuts")
                        .items(vec![
                            SettingItem::new(
                                "Editable Shortcuts",
                                SettingField::render({
                                    let c_kb = ctrl_ref.clone();
                                    let v_kb = this_view;
                                    move |_, _, cx| {
                                        let theme = cx.theme();
                                        let c_reset_all = c_kb.clone();
                                        let v_reset_all = v_kb.clone();
                                        v_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .child(Input::new(&kb_search_state).small()),
                                                    )
                                                    .child(
                                                        Button::new("platinum-kb-reset-all")
                                                            .ghost()
                                                            .xsmall()
                                                            .label("Reset all")
                                                            .on_click(move |_, _, cx| {
                                                                c_reset_all.update(cx, |ctrl, cx| {
                                                                    let _ = ctrl.reset_all_keybindings(cx);
                                                                });
                                                                v_reset_all.update(cx, |v, cx| {
                                                                    v.kb_editing_action = None;
                                                                    v.kb_error = None;
                                                                    cx.notify();
                                                                });
                                                            }),
                                                    ),
                                            )
                                            .when(!kb_conflicts.is_empty(), |box_el| {
                                                let summary = kb_conflicts
                                                    .iter()
                                                    .map(|cf| {
                                                        format!(
                                                            "{} ({})",
                                                            format_chord_macos(&cf.chord),
                                                            cf.action_ids.join(", ")
                                                        )
                                                    })
                                                    .collect::<Vec<_>>()
                                                    .join(" · ");
                                                box_el.child(Alert::warning(
                                                    "platinum-kb-conflict-alert",
                                                    format!("Shortcut conflict: {summary}"),
                                                ))
                                            })
                                            .when_some(kb_error.clone(), |box_el, err| {
                                                box_el.child(Alert::error("platinum-kb-err", err))
                                            })
                                            .children(kb_entries.iter().map(|entry| {
                                                let is_editing = kb_editing_action.as_deref()
                                                    == Some(entry.action_id.as_str());
                                                let aid_edit = entry.action_id.clone();
                                                let aid_save = entry.action_id.clone();
                                                let aid_clear = entry.action_id.clone();
                                                let aid_reset = entry.action_id.clone();
                                                let current_chord_raw =
                                                    entry.chord.clone().unwrap_or_default();
                                                let v_start = v_kb.clone();
                                                let v_save = v_kb.clone();
                                                let c_save = c_kb.clone();
                                                let c_clear = c_kb.clone();
                                                let c_reset = c_kb.clone();
                                                let chord_state_start = kb_chord_state.clone();
                                                let chord_state_save = kb_chord_state.clone();
                                                h_flex()
                                                    .min_h(px(density.row_height_px))
                                                    .py(px(density.row_inset_y_px))
                                                    .gap_2()
                                                    .justify_between()
                                                    .items_center()
                                                    .border_b_1()
                                                    .border_color(theme.border)
                                                    .child(
                                                        v_flex()
                                                            .min_w_0()
                                                            .flex_1()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_medium()
                                                                    .child(entry.label.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child(format!(
                                                                        "{} · {}",
                                                                        entry.category,
                                                                        entry.context.label()
                                                                    )),
                                                            ),
                                                    )
                                                    .child(if is_editing {
                                                        h_flex()
                                                            .gap_1()
                                                            .items_center()
                                                            .child(
                                                                div()
                                                                    .w(rems(10.0))
                                                                    .child(
                                                                        Input::new(&kb_chord_state)
                                                                            .small(),
                                                                    ),
                                                            )
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("kb-save-{aid_save}"),
                                                                ))
                                                                .primary()
                                                                .xsmall()
                                                                .label("Apply")
                                                                .on_click(move |_, _, cx| {
                                                                    let raw = chord_state_save
                                                                        .read(cx)
                                                                        .value()
                                                                        .to_string();
                                                                    let res = c_save.update(
                                                                        cx,
                                                                        |ctrl, cx| {
                                                                            ctrl.set_keybinding(
                                                                                &aid_save,
                                                                                &raw,
                                                                                None,
                                                                                cx,
                                                                            )
                                                                        },
                                                                    );
                                                                    v_save.update(cx, |v, cx| {
                                                                        match res {
                                                                            Ok(()) => {
                                                                                v.kb_editing_action =
                                                                                    None;
                                                                                v.kb_error = None;
                                                                            }
                                                                            Err(err) => {
                                                                                v.kb_error = Some(
                                                                                    err.to_string(),
                                                                                );
                                                                            }
                                                                        }
                                                                        cx.notify();
                                                                    });
                                                                }),
                                                            )
                                                            .into_any_element()
                                                    } else {
                                                        h_flex()
                                                            .gap_1()
                                                            .items_center()
                                                            .child(match entry.chord.as_deref() {
                                                                Some(c) => Kbd::label(
                                                                    format_chord_macos(c),
                                                                )
                                                                .into_any_element(),
                                                                None => div()
                                                                    .text_xs()
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child("Unassigned")
                                                                    .into_any_element(),
                                                            })
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("kb-edit-{aid_edit}"),
                                                                ))
                                                                .ghost()
                                                                .xsmall()
                                                                .label("Edit")
                                                                .on_click(move |_, window, cx| {
                                                                    let val =
                                                                        current_chord_raw.clone();
                                                                    chord_state_start.update(
                                                                        cx,
                                                                        |st, cx| {
                                                                            st.set_value(
                                                                                val, window, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                    let act = aid_edit.clone();
                                                                    v_start.update(cx, |v, cx| {
                                                                        v.kb_editing_action =
                                                                            Some(act);
                                                                        v.kb_error = None;
                                                                        cx.notify();
                                                                    });
                                                                }),
                                                            )
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("kb-clear-{aid_clear}"),
                                                                ))
                                                                .ghost()
                                                                .xsmall()
                                                                .label("Clear")
                                                                .on_click(move |_, _, cx| {
                                                                    c_clear.update(
                                                                        cx,
                                                                        |ctrl, cx| {
                                                                            let _ = ctrl
                                                                                .unassign_keybinding(
                                                                                    &aid_clear, cx,
                                                                                );
                                                                        },
                                                                    );
                                                                }),
                                                            )
                                                            .when(entry.customized, |row| {
                                                                row.child(
                                                                    Button::new(
                                                                        SharedString::from(
                                                                            format!(
                                                                                "kb-reset-{aid_reset}"
                                                                            ),
                                                                        ),
                                                                    )
                                                                    .ghost()
                                                                    .xsmall()
                                                                    .label("Reset")
                                                                    .on_click(move |_, _, cx| {
                                                                        c_reset.update(
                                                                            cx,
                                                                            |ctrl, cx| {
                                                                                let _ = ctrl
                                                                                    .reset_keybinding(
                                                                                        &aid_reset,
                                                                                        cx,
                                                                                    );
                                                                            },
                                                                        );
                                                                    }),
                                                                )
                                                            })
                                                            .into_any_element()
                                                    })
                                            }))
                                    }
                                }),
                            )
                            .layout(Axis::Vertical),
                        ]),
                ]),
            SettingPage::new("Notifications")
                .icon(app_icon_name(AppIcon::Notifications))
                .groups(vec![
                    SettingGroup::new()
                        .title("Desktop Notifications")
                        .items(vec![
                            SettingItem::new(
                                "Enable native notifications",
                                SettingField::switch(
                                    {
                                        let c = ctrl_ref.clone();
                                        move |cx: &App| {
                                            c.read(cx)
                                                .notifications
                                                .preferences()
                                                .os_notifications_enabled
                                        }
                                    },
                                    {
                                        let c = ctrl_ref.clone();
                                        move |val: bool, cx: &mut App| {
                                            c.update(cx, |ctrl, cx| {
                                                let mut prefs =
                                                    ctrl.notifications.preferences().clone();
                                                prefs.os_notifications_enabled = val;
                                                ctrl.notifications.set_preferences(prefs);
                                                cx.notify();
                                            });
                                        }
                                    },
                                )
                                .default_value(true),
                            ),
                            SettingItem::new(
                                "Completed background runs",
                                SettingField::switch(
                                    {
                                        let c = ctrl_ref.clone();
                                        move |cx: &App| {
                                            c.read(cx).notifications.preferences().notify_completed
                                        }
                                    },
                                    {
                                        let c = ctrl_ref.clone();
                                        move |val: bool, cx: &mut App| {
                                            c.update(cx, |ctrl, cx| {
                                                let mut prefs =
                                                    ctrl.notifications.preferences().clone();
                                                prefs.notify_completed = val;
                                                ctrl.notifications.set_preferences(prefs);
                                                cx.notify();
                                            });
                                        }
                                    },
                                )
                                .default_value(true),
                            ),
                            SettingItem::new(
                                "Questions & approval requests",
                                SettingField::switch(
                                    {
                                        let c = ctrl_ref.clone();
                                        move |cx: &App| {
                                            c.read(cx)
                                                .notifications
                                                .preferences()
                                                .notify_needs_input
                                        }
                                    },
                                    {
                                        let c = ctrl_ref.clone();
                                        move |val: bool, cx: &mut App| {
                                            c.update(cx, |ctrl, cx| {
                                                let mut prefs =
                                                    ctrl.notifications.preferences().clone();
                                                prefs.notify_needs_input = val;
                                                ctrl.notifications.set_preferences(prefs);
                                                cx.notify();
                                            });
                                        }
                                    },
                                )
                                .default_value(true),
                            ),
                            SettingItem::new(
                                "Private notification text",
                                SettingField::switch(
                                    {
                                        let c = ctrl_ref.clone();
                                        move |cx: &App| {
                                            c.read(cx).notifications.preferences().private_text
                                        }
                                    },
                                    {
                                        let c = ctrl_ref;
                                        move |val: bool, cx: &mut App| {
                                            c.update(cx, |ctrl, cx| {
                                                let mut prefs =
                                                    ctrl.notifications.preferences().clone();
                                                prefs.private_text = val;
                                                ctrl.notifications.set_preferences(prefs);
                                                cx.notify();
                                            });
                                        }
                                    },
                                )
                                .default_value(false),
                            )
                            .description(
                                "Hide thread titles and message previews from macOS alert banners.",
                            ),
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
            build_sources_page(
                self.controller.clone(),
                sources_list,
                review_items,
                archive_summary,
                archive_b64,
            ),
        ]
    }
}

fn build_sources_page(
    controller: Entity<DesktopController>,
    sources_list: Vec<SourceConnectionSummary>,
    review_items: Vec<ReviewQueueItem>,
    archive_summary: Option<String>,
    archive_b64: Option<String>,
) -> SettingPage {
    let ctrl_sources = controller.clone();
    let ctrl_archive = controller;
    SettingPage::new("Sources")
        .icon(IconName::FolderOpen)
        .groups(vec![
            SettingGroup::new()
                .title("Connected Sources & Coverage")
                .items(vec![
                    SettingItem::new(
                        "Memory Sources",
                        SettingField::render(move |_, _, cx| {
                            render_sources_list_panel(&sources_list, ctrl_sources.clone(), cx)
                        }),
                    )
                    .layout(Axis::Vertical),
                ]),
            SettingGroup::new()
                .title("Review Queue")
                .items(vec![
                    SettingItem::new(
                        "Pending Assumptions",
                        SettingField::render(move |_, _, cx| {
                            render_review_queue_panel(&review_items, cx)
                        }),
                    )
                    .layout(Axis::Vertical),
                ]),
            SettingGroup::new()
                .title("Portable Memory Archive")
                .items(vec![
                    SettingItem::new(
                        "Export & Restore",
                        SettingField::render(move |_, _, cx| {
                            render_archive_controls_panel(
                                archive_summary.clone(),
                                archive_b64.clone(),
                                ctrl_archive.clone(),
                                cx,
                            )
                        }),
                    )
                    .layout(Axis::Vertical),
                ]),
        ])
}

fn render_sources_list_panel(
    sources: &[SourceConnectionSummary],
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    v_flex()
        .id("platinum-sources-list")
        .test_support()
        .w_full()
        .gap_2()
        .when(sources.is_empty(), |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("No sources connected yet. Use Onboarding or Connect Source to begin."),
            )
        })
        .children(
            sources
                .iter()
                .cloned()
                .map(|src| render_source_row(src, controller.clone(), cx)),
        )
}

fn render_source_row(
    src: SourceConnectionSummary,
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let coverage = src
        .covered_intervals
        .first()
        .map(|c| format!("{} → {}", c.start, c.end))
        .unwrap_or_else(|| "No coverage yet".into());
    let gap_label = if src.gaps.is_empty() {
        "0 gaps".to_string()
    } else {
        format!("{} gap(s)", src.gaps.len())
    };
    let stage_summary = format!(
        "read {} · filed {} · searchable {} · pending {} · applied {}",
        src.counts.read,
        src.counts.filed,
        src.counts.searchable,
        src.counts.hypotheses_pending,
        src.counts.applied
    );
    let sid = src.id.clone();
    let c_pause = controller.clone();
    let c_resume = controller.clone();
    let c_disc = controller.clone();
    let c_stop = controller.clone();
    let c_erase = controller;

    v_flex()
        .p_2p5()
        .gap_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .child(format!("{} ({})", src.adapter, src.preset)),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(Tag::secondary().xsmall().child(src.status.label()))
                        .child(Tag::secondary().xsmall().child(if src.keep_up_to_date {
                            "Keep up to date: On"
                        } else {
                            "Keep up to date: Off"
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "Coverage: {coverage} · {gap_label} · {}",
                    src.processing_location
                )),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(stage_summary),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .child(source_control_button(
                    format!("src-pause-{sid}"),
                    "Pause",
                    sid.clone(),
                    SourceControlCommand::Pause,
                    c_pause,
                ))
                .child(source_control_button(
                    format!("src-resume-{sid}"),
                    "Resume",
                    sid.clone(),
                    SourceControlCommand::Resume,
                    c_resume,
                ))
                .child(source_control_button(
                    format!("src-disconnect-{sid}"),
                    "Disconnect",
                    sid.clone(),
                    SourceControlCommand::Disconnect {
                        retain_allowed_history: true,
                    },
                    c_disc,
                ))
                .child(source_control_button(
                    format!("src-stop-{sid}"),
                    "Stop using",
                    sid.clone(),
                    SourceControlCommand::StopUsing,
                    c_stop,
                ))
                .child(source_control_button(
                    format!("src-erase-{sid}"),
                    "Remove imported data",
                    sid,
                    SourceControlCommand::RemoveImportedData,
                    c_erase,
                )),
        )
}

fn source_control_button(
    id: String,
    label: &'static str,
    source_id: String,
    cmd: SourceControlCommand,
    controller: Entity<DesktopController>,
) -> impl IntoElement {
    Button::new(SharedString::from(id))
        .xsmall()
        .outline()
        .label(label)
        .on_click(move |_, _, cx| {
            let sid = source_id.clone();
            let command = cmd.clone();
            controller.update(cx, |ctrl, cx| {
                let _ = ctrl.control_memory_source(&sid, command, cx);
            });
        })
}

fn render_review_queue_panel(
    items: &[ReviewQueueItem],
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    v_flex()
        .id("platinum-sources-reviews")
        .test_support()
        .w_full()
        .gap_1p5()
        .when(items.is_empty(), |el| {
            el.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Quiet queue — no pending belief reviews right now."),
            )
        })
        .children(items.iter().map(|item| {
            v_flex()
                .p_2()
                .gap_0p5()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(div().text_xs().font_semibold().child(item.prompt.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} · {}", item.evidence_summary, item.why_now)),
                )
        }))
}

fn render_archive_controls_panel(
    summary: Option<String>,
    last_b64: Option<String>,
    controller: Entity<DesktopController>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let ctrl_export = controller.clone();
    let ctrl_restore = controller;
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("platinum-sources-export-archive")
                        .xsmall()
                        .outline()
                        .label("Export memory")
                        .on_click(move |_, _, cx| {
                            ctrl_export.update(cx, |ctrl, cx| {
                                let _ = ctrl.export_memory_archive(false, cx);
                            });
                        }),
                )
                .child(
                    Button::new("platinum-sources-restore-archive")
                        .xsmall()
                        .ghost()
                        .label("Restore archive")
                        .on_click(move |_, _, cx| {
                            let payload = last_b64
                                .clone()
                                .unwrap_or_else(|| "dGhlb3JlbS1hcmNoaXZlLXYx".into());
                            ctrl_restore.update(cx, |ctrl, cx| {
                                let _ = ctrl.restore_memory_archive(&payload, "local-owner", cx);
                            });
                        }),
                ),
        )
        .when_some(summary, |el, text| {
            el.child(
                div()
                    .id("platinum-sources-archive-summary")
                    .test_support()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(text),
            )
        })
}

/// Visual mini-UI swatch card painted directly from the preset's canonical `ResolvedPalette`
/// so preview thumbnails always match the exact tokens applied to the live app (`P4-02`, `P4-AT-12`).
fn render_theme_swatch_card(
    preset: &ThemePresetSpec,
    is_selected: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let p = &preset.palette;
    let bg = try_parse_color(&p.canvas).unwrap_or(theme.background);
    let sb = try_parse_color(&p.panel).unwrap_or(theme.sidebar);
    let surf = try_parse_color(&p.elevated).unwrap_or(theme.secondary);
    let sel = try_parse_color(&p.selection).unwrap_or(theme.list_active);
    let accent = try_parse_color(&p.action_accent).unwrap_or(theme.primary);
    let border = try_parse_color(&p.separator).unwrap_or(theme.border);
    let text_muted = try_parse_color(&p.text_secondary).unwrap_or(theme.muted_foreground);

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
            // Mini UI wireframe preview using the exact resolved tokens (`canvas`, `panel`, `elevated`, `selection`, `action_accent`, `separator`)
            h_flex()
                .w_full()
                .h(px(64.0))
                .rounded_md()
                .border_1()
                .border_color(border)
                .bg(bg)
                .overflow_hidden()
                .child(
                    // Mini sidebar (`panel` + `selection` row)
                    v_flex()
                        .w(px(34.0))
                        .h_full()
                        .p_1p5()
                        .gap_1()
                        .bg(sb)
                        .border_r_1()
                        .border_color(border)
                        .child(div().h(px(5.0)).w_full().rounded_sm().bg(sel))
                        .child(div().h(px(4.0)).w(px(20.0)).rounded_sm().bg(surf))
                        .child(div().h(px(4.0)).w(px(16.0)).rounded_sm().bg(surf)),
                )
                .child(
                    // Mini thread + composer area (`canvas` + `elevated` + `action_accent` button)
                    v_flex()
                        .flex_1()
                        .h_full()
                        .p_2()
                        .justify_between()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(div().h(px(5.0)).w(px(54.0)).rounded_sm().bg(surf))
                                .child(div().h(px(4.0)).w(px(74.0)).rounded_sm().bg(text_muted)),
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
        // Scope switcher appears ONLY on scoped pages (`General` = page 0, `P3-06 #4`).
        let current_page_ix = self.settings_state.read(cx).selected_index().page_ix;
        let page_supports_scope = current_page_ix == 0;
        let show_sub_strip = page_supports_scope || !failed_writes.is_empty();

        let ctrl_scope_dev = self.controller.clone();
        let ctrl_scope_env = self.controller.clone();
        let ctrl_scope_proj = self.controller.clone();
        let env_for_btn = active_env.clone();
        let env_for_proj_btn = active_env;
        let proj_for_btn = active_project;

        v_flex()
            .id("platinum-settings-view")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .when(show_sub_strip, |el| {
                // Contextual scope & unsaved-write sub-strip (Back + Settings live once in TitleBar)
                el.child(
                    h_flex()
                        .px_4()
                        .py_2()
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(h_flex().gap_2().items_center().when_some(
                            failed_writes.first().cloned(),
                            |row, failed| {
                                let ctrl_retry = self.controller.clone();
                                let target_scope = failed.scope.clone();
                                let friendly_name = setting_display_name(&failed.key).to_string();
                                row.child(
                                    h_flex()
                                        .id("platinum-settings-failed-banner-0")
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
                            },
                        ))
                        .when(page_supports_scope, |row| {
                            row.child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .mr_1()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Scope:"),
                                    )
                                    .child(
                                        Button::new("platinum-scope-device")
                                            .xsmall()
                                            .label("This device")
                                            .when(matches!(scope, SettingScope::Device), |b| {
                                                b.primary()
                                            })
                                            .when(!matches!(scope, SettingScope::Device), |b| {
                                                b.outline()
                                            })
                                            .on_click(move |_, _, cx| {
                                                ctrl_scope_dev.update(cx, |ctrl, cx| {
                                                    ctrl.set_settings_scope(
                                                        SettingScope::Device,
                                                        cx,
                                                    );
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
                            )
                        }),
                )
            })
            .child(
                div()
                    .id("platinum-settings-form")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .max_w(px(SETTINGS_FORM_MAX_WIDTH_PX))
                    .child(
                        Settings::new("platinum-settings-shell")
                            .state(&self.settings_state)
                            .with_group_variant(GroupBoxVariant::Normal)
                            .pages(pages),
                    ),
            )
    }
}
