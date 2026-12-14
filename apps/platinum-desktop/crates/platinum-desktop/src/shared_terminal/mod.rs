//! The shared terminal pane (SPEC-PLATINUM-UNIFIED-WORKSPACE-1.0 D10, PUW-043..047).
//!
//! Theorem-UI's Shell pane (`theorem-workbench-process` over `theorem-workbench-vt`)
//! rendered natively: the same model the web terminal drives, its cells drawn as
//! GPUI text, its terminal effects performed by
//! [`platinum_theorem::environment_terminal`] against the Theorem environment host.
//! Platinum does not own a terminal state machine here; the pane and the host do.
//!
//! Until the PUW-048 cutover this mounts only when a source is chosen
//! ([`SharedTerminalSource::from_env`]): the active Theorem environment, through
//! its admitted connection, or a directly configured host. Otherwise the
//! workbench keeps the legacy terminal view.

pub mod cells;
pub mod keys;
pub mod root;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, ClipboardItem, Context, FocusHandle, Focusable, FontStyle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent,
    SharedString, StrikethroughStyle, Styled as _, StyledText, Task, TextRun, UnderlineStyle,
    Window, canvas, div, font, px,
};
use keybinds::Mods;
use platinum_theorem::environment_terminal::{EnvironmentEndpoint, EnvironmentTerminal};
use theorem_workbench_core::completion::{ClipboardText, Completion, CompletionPayload, Outcome};
use theorem_workbench_core::panel::{Button, PointerKind};
use theorem_workbench_core::{Effect, EffectBody, Inbound, Owner};

use crate::controller::DesktopController;
use cells::Tokens;
use root::{KeyRoute, SharedRoot};

/// Where the shared pane's terminals live. Read from the environment, so no
/// credential is ever an argument: the host's token comes from a file.
#[derive(Clone, Debug)]
pub struct SharedTerminalConfig {
    pub endpoint: EnvironmentEndpoint,
    pub environment: Option<String>,
}

impl SharedTerminalConfig {
    /// From `PLATINUM_ENVIRONMENT_HOST_URL` (a `theorem-ide-host --http`, passed as
    /// `url`), `PLATINUM_ENVIRONMENT_HOST_TOKEN_FILE`, `PLATINUM_ENVIRONMENT_HOST_TENANT`
    /// and `PLATINUM_ENVIRONMENT_WORKSPACE`; an error names what is missing.
    fn read(url: &str, var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let need = |name: &str| {
            var(name)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{name} is not set"))
        };
        let token_file = need("PLATINUM_ENVIRONMENT_HOST_TOKEN_FILE")?;
        let token = std::fs::read_to_string(&token_file)
            .map_err(|error| format!("The host token file could not be read: {error}"))?;
        let token = token.trim();
        if token.is_empty() {
            return Err("The host token file is empty".into());
        }
        let tenant = need("PLATINUM_ENVIRONMENT_HOST_TENANT")?;
        let workspace = need("PLATINUM_ENVIRONMENT_WORKSPACE")?;
        Ok(Self {
            endpoint: EnvironmentEndpoint::direct_host(url, &workspace, token, &tenant),
            environment: var("PLATINUM_ENVIRONMENT_NAME").filter(|v| !v.is_empty()),
        })
    }
}

/// Where the shared pane takes its host from.
#[derive(Clone, Debug)]
pub enum SharedTerminalSource {
    /// `PLATINUM_SHARED_TERMINAL=environment`: the active Theorem environment's
    /// connection, for the active project. The Theorem server forwards to the
    /// tenant's IDE host; the pane rebinds when the environment or project changes.
    Environment,
    /// A directly configured `theorem-ide-host` ([`SharedTerminalConfig`]).
    Direct(SharedTerminalConfig),
}

impl SharedTerminalSource {
    /// `None` when nothing selects the shared pane; an error names what is wrong
    /// when something does.
    pub fn from_env() -> Option<Result<Self, String>> {
        Self::read(|name| std::env::var(name).ok())
    }

    fn read(var: impl Fn(&str) -> Option<String>) -> Option<Result<Self, String>> {
        match var("PLATINUM_SHARED_TERMINAL").as_deref().map(str::trim) {
            Some("environment") => return Some(Ok(Self::Environment)),
            Some("" | "direct") | None => {}
            Some(other) => {
                return Some(Err(format!(
                    "PLATINUM_SHARED_TERMINAL is \"{other}\"; it takes \"environment\" or \"direct\""
                )));
            }
        }
        let url = var("PLATINUM_ENVIRONMENT_HOST_URL").filter(|u| !u.is_empty())?;
        Some(SharedTerminalConfig::read(&url, var).map(Self::Direct))
    }
}

/// How often the pane drains the host's messages and ticks its model: quickly
/// while anything is happening, slowly when nothing has for a while.
const BUSY_POLL: Duration = Duration::from_millis(16);
const IDLE_POLL: Duration = Duration::from_millis(100);
const BUSY_FOR: Duration = Duration::from_secs(2);

/// The cell grid's metrics for the current terminal font.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Metrics {
    cell_w: Pixels,
    line_h: Pixels,
    font_px: Pixels,
}

pub struct SharedTerminalView {
    controller: gpui_kit::Entity<DesktopController>,
    root: SharedRoot,
    /// The environment workspace this pane's terminals live in.
    workspace: String,
    owner: EnvironmentTerminal,
    tokens: Tokens,
    theme: theorem_workbench_core::Theme,
    focus_handle: FocusHandle,
    /// Where the grid's top-left corner was last painted, for pointer cells.
    origin: Point<Pixels>,
    metrics: Option<Metrics>,
    /// The pixel size last measured, so a repaint does not resize again.
    measured: Option<(Pixels, Pixels)>,
    pointer_down: bool,
    inbound: mpsc::Receiver<Inbound>,
    /// The last input or host message: the pane polls quickly for a while after it.
    last_activity: Instant,
    _pump: Task<()>,
}

impl Drop for SharedTerminalView {
    /// A closed or rebound pane stops following its host. Its programs keep running.
    fn drop(&mut self) {
        self.owner.shutdown();
    }
}

impl SharedTerminalView {
    pub fn new(
        controller: gpui_kit::Entity<DesktopController>,
        config: SharedTerminalConfig,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tokens = Tokens::of(cx.theme());
        let nonce = format!("p{:x}", uuid::Uuid::new_v4().as_u128() as u64);
        let workspace = config.endpoint.workspace.clone();
        let root = SharedRoot::new(
            &workspace,
            config.environment.as_deref(),
            &nonce,
            tokens.palette(),
        );
        // The owner answers from tokio's threads; the view drains on its own
        // timer, so no foreign thread ever wakes GPUI's executor.
        let (send, inbound) = mpsc::channel::<Inbound>();
        let runtime = controller.read(cx).runtime_handle();
        let owner = EnvironmentTerminal::start(config.endpoint, runtime, nonce, move |message| {
            let _ = send.send(message);
        });
        let pump = cx.spawn(async move |this, cx| {
            loop {
                let Ok(active) = this.update(cx, |view, cx| view.pump(cx)) else {
                    break;
                };
                let wait = if active { BUSY_POLL } else { IDLE_POLL };
                cx.background_executor().timer(wait).await;
            }
        });
        Self {
            controller,
            root,
            workspace,
            owner,
            theme: tokens.theme(),
            tokens,
            focus_handle: cx.focus_handle(),
            origin: Point::default(),
            metrics: None,
            measured: None,
            pointer_down: false,
            inbound,
            last_activity: Instant::now(),
            _pump: pump,
        }
    }

    /// Apply what the host sent since the last call, and tick. Returns whether the
    /// pane is busy, so the next poll comes soon.
    fn pump(&mut self, cx: &mut Context<Self>) -> bool {
        let mut effects = Vec::new();
        while let Ok(message) = self.inbound.try_recv() {
            self.last_activity = Instant::now();
            effects.extend(self.root.inbound(message));
        }
        self.settle(effects, cx);
        self.last_activity.elapsed() < BUSY_FOR
    }

    /// Perform `effects` and whatever a tick emits after them, then repaint if
    /// the model changed.
    fn settle(&mut self, mut effects: Vec<Effect>, cx: &mut Context<Self>) {
        effects.extend(self.root.tick());
        // Answers to host-owned effects go straight back in and may emit more.
        let mut rounds = 0;
        while !effects.is_empty() && rounds < 8 {
            rounds += 1;
            let mut more = Vec::new();
            for effect in effects.drain(..) {
                if let Some(answer) = self.perform(effect, cx) {
                    more.extend(self.root.inbound(Inbound::Completion(answer)));
                }
            }
            effects = more;
        }
        if self.root.take_dirty() {
            cx.notify();
        }
    }

    /// Terminal effects go to the environment host; clipboard effects are
    /// Platinum's, answered at once. Anything else is refused, never dropped.
    fn perform(&mut self, effect: Effect, cx: &mut Context<Self>) -> Option<Completion> {
        let answer = |outcome, payload| {
            let mut done = Completion::new(effect.id, effect.resource.clone(), outcome);
            done.revision = effect.revision.clone();
            done.generation = effect.generation;
            done.payload = payload;
            done
        };
        match &effect.body {
            EffectBody::ClipboardWrite(write) => {
                cx.write_to_clipboard(ClipboardItem::new_string(write.text.clone()));
                Some(answer(Outcome::Accepted, None))
            }
            EffectBody::ClipboardRead => {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                Some(match text {
                    Some(text) => answer(
                        Outcome::Accepted,
                        Some(CompletionPayload::Clipboard(ClipboardText { text })),
                    ),
                    None => answer(
                        Outcome::Refused {
                            code: "clipboard_empty".into(),
                            reason: "The clipboard holds no text".into(),
                        },
                        None,
                    ),
                })
            }
            _ if effect.kind().owner() == Owner::Terminal => {
                self.owner.perform(effect);
                None
            }
            _ => Some(answer(
                Outcome::Refused {
                    code: "missing_capability".into(),
                    reason:
                        "Platinum's shared terminal performs terminal and clipboard effects only"
                            .into(),
                },
                None,
            )),
        }
    }

    /// The pane's text as it is drawn, one line per row, trailing blanks trimmed:
    /// what a screen reader or a test reads.
    pub fn screen(&self) -> String {
        let buf = self.root.draw(&self.theme, true);
        cells::rows(&buf, &self.tokens)
            .into_iter()
            .map(|row| row.text.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The cell grid the pane is sized to.
    pub fn grid(&self) -> (u16, u16) {
        self.root.grid()
    }

    /// The environment workspace this pane is bound to.
    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    fn metrics(&mut self, window: &mut Window, cx: &App) -> Metrics {
        let appearance = self.controller.read(cx).appearance.active();
        let family = appearance.terminal_font_family.clone();
        let font_px = px(appearance.terminal_font_size_px);
        let text = window.text_system();
        let font_id = text.resolve_font(&font(SharedString::from(family)));
        let cell_w = text
            .advance(font_id, font_px, 'm')
            .map(|size| size.width)
            .unwrap_or(font_px * 0.6);
        let metrics = Metrics {
            cell_w,
            line_h: (font_px * 1.42).round(),
            font_px,
        };
        self.metrics = Some(metrics);
        metrics
    }

    /// The pane was laid out at `size`: fit the grid to it.
    fn measured(&mut self, origin: Point<Pixels>, size: (Pixels, Pixels), cx: &mut Context<Self>) {
        self.origin = origin;
        if self.measured == Some(size) {
            return;
        }
        let Some(m) = self.metrics else { return };
        self.measured = Some(size);
        let cols = (f32::from(size.0) / f32::from(m.cell_w)).floor().max(2.0) as u16;
        let rows = (f32::from(size.1) / f32::from(m.line_h)).floor().max(2.0) as u16;
        if self.root.grid() != (cols, rows) {
            let effects = self
                .root
                .resize(cols, rows, m.cell_w.into(), m.line_h.into());
            self.settle(effects, cx);
            cx.notify();
        }
    }

    fn cell_at(&self, position: Point<Pixels>) -> (i32, i32) {
        let Some(m) = self.metrics else { return (0, 0) };
        let x = f32::from(position.x - self.origin.x) / f32::from(m.cell_w);
        let y = f32::from(position.y - self.origin.y) / f32::from(m.line_h);
        (x.floor() as i32, y.floor() as i32)
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_activity = Instant::now();
        let keystroke = &event.keystroke;
        let inputs = keys::inputs(keys::Pressed::of(keystroke), root::platform());
        let (route, effects) = self.root.key(inputs.reported, inputs.positional);
        let mut handled = route == KeyRoute::Consumed;
        let mut effects = effects;
        if matches!(route, KeyRoute::Text | KeyRoute::Ignored)
            && let Some(text) = inputs.text.as_deref()
            && self.root.text_entry()
        {
            effects.extend(self.root.text(text));
            handled = true;
        }
        // Paste is the platform's: Cmd+V that the pane did not take reads the clipboard.
        let modifiers = keystroke.modifiers;
        if route != KeyRoute::Consumed
            && modifiers.platform
            && !modifiers.control
            && !modifiers.alt
            && keystroke.key.eq_ignore_ascii_case("v")
            && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
        {
            effects.extend(self.root.paste(&text));
            handled = true;
        }
        self.settle(effects, cx);
        if handled {
            cx.stop_propagation();
        }
    }

    fn mods(modifiers: gpui_kit::Modifiers) -> Mods {
        let mut mods = Mods::NONE;
        mods.set(Mods::CTRL, modifiers.control);
        mods.set(Mods::ALT, modifiers.alt);
        mods.set(Mods::SHIFT, modifiers.shift);
        mods.set(Mods::CMD, modifiers.platform);
        mods
    }

    fn button(button: MouseButton) -> Option<Button> {
        match button {
            MouseButton::Left => Some(Button::Left),
            MouseButton::Middle => Some(Button::Middle),
            MouseButton::Right => Some(Button::Right),
            _ => None,
        }
    }

    fn handle_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let Some(button) = Self::button(event.button) else {
            return;
        };
        let (x, y) = self.cell_at(event.position);
        self.pointer_down = true;
        let effects =
            self.root
                .pointer(PointerKind::Down(button), x, y, Self::mods(event.modifiers));
        self.settle(effects, cx);
    }

    fn handle_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(button) = Self::button(event.button) else {
            return;
        };
        let (x, y) = self.cell_at(event.position);
        self.pointer_down = false;
        let effects = self
            .root
            .pointer(PointerKind::Up(button), x, y, Self::mods(event.modifiers));
        self.settle(effects, cx);
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pointer_down {
            return;
        }
        let (x, y) = self.cell_at(event.position);
        let effects = self
            .root
            .pointer(PointerKind::Move, x, y, Self::mods(event.modifiers));
        self.settle(effects, cx);
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.metrics else { return };
        let delta = event.delta.pixel_delta(m.line_h);
        // GPUI's positive y is content moving down (scrolling up); the pane's is down.
        let dy = -(f32::from(delta.y) / f32::from(m.line_h)).round() as i16;
        if dy == 0 {
            return;
        }
        let (x, y) = self.cell_at(event.position);
        let effects = self.root.pointer(
            PointerKind::Wheel { dx: 0, dy },
            x,
            y,
            Self::mods(event.modifiers),
        );
        self.settle(effects, cx);
    }

    fn row_element(&self, row: cells::Row, m: Metrics, family: &SharedString) -> impl IntoElement {
        let base = font(family.clone());
        let runs = row
            .runs
            .iter()
            .map(|run| TextRun {
                len: run.len,
                font: gpui_kit::Font {
                    weight: if run.bold {
                        FontWeight::BOLD
                    } else {
                        base.weight
                    },
                    style: if run.italic {
                        FontStyle::Italic
                    } else {
                        base.style
                    },
                    ..base.clone()
                },
                color: run.fg,
                background_color: Some(run.bg),
                underline: run.underline.then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(run.fg),
                    wavy: false,
                }),
                strikethrough: run.strike.then(|| StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(run.fg),
                }),
            })
            .collect();
        div()
            .h(m.line_h)
            .line_height(m.line_h)
            .whitespace_nowrap()
            .child(StyledText::new(row.text).with_runs(runs))
    }
}

impl Focusable for SharedTerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SharedTerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = Tokens::of(cx.theme());
        if tokens != self.tokens {
            // The pane's chrome follows the theme at once; a running program's
            // colours were fixed when the pane was registered.
            self.theme = tokens.theme();
            self.tokens = tokens;
        }
        let m = self.metrics(window, cx);
        let family = SharedString::from(
            self.controller
                .read(cx)
                .appearance
                .active()
                .terminal_font_family
                .clone(),
        );
        let focused = self.focus_handle.is_focused(window);
        let buf = self.root.draw(&self.theme, focused);
        let rows = cells::rows(&buf, &self.tokens);
        let this = cx.entity();
        div()
            .id("platinum-shared-terminal")
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::handle_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::handle_mouse_up))
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_scroll(cx.listener(Self::handle_scroll))
            .relative()
            .flex_1()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(self.tokens.background)
            .font_family(family.clone())
            .text_size(m.font_px)
            .cursor_text()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let size = (bounds.size.width, bounds.size.height);
                        this.update(cx, |view, cx| view.measured(bounds.origin, size, cx));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .children(
                rows.into_iter()
                    .map(|row| self.row_element(row, m, &family)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_configuration_names_what_is_missing_and_keeps_the_token_out_of_debug() {
        let dir = tempfile_dir();
        let token = dir.join("token");
        std::fs::write(&token, "secret-token\n").unwrap();
        let vars = |name: &str| match name {
            "PLATINUM_ENVIRONMENT_HOST_TOKEN_FILE" => Some(token.display().to_string()),
            "PLATINUM_ENVIRONMENT_HOST_TENANT" => Some("tenant".into()),
            "PLATINUM_ENVIRONMENT_WORKSPACE" => Some("ws".into()),
            _ => None,
        };
        let config = SharedTerminalConfig::read("http://127.0.0.1:8790/", vars).unwrap();
        assert_eq!(config.endpoint.base_url, "http://127.0.0.1:8790");
        assert_eq!(config.endpoint.workspace, "ws");
        assert!(!format!("{config:?}").contains("secret-token"));
        let missing = SharedTerminalConfig::read("http://h", |name| match name {
            "PLATINUM_ENVIRONMENT_HOST_TOKEN_FILE" => Some(token.display().to_string()),
            _ => None,
        })
        .unwrap_err();
        assert_eq!(missing, "PLATINUM_ENVIRONMENT_HOST_TENANT is not set");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_source_is_the_environment_only_when_asked_and_a_wrong_word_is_named() {
        let with = |choice: Option<&'static str>| {
            move |name: &str| match name {
                "PLATINUM_SHARED_TERMINAL" => choice.map(str::to_owned),
                _ => None,
            }
        };
        assert!(matches!(
            SharedTerminalSource::read(with(Some("environment"))),
            Some(Ok(SharedTerminalSource::Environment))
        ));
        // Nothing chosen and no host configured: the legacy pane stays.
        assert!(SharedTerminalSource::read(with(None)).is_none());
        assert!(SharedTerminalSource::read(with(Some("direct"))).is_none());
        let wrong = SharedTerminalSource::read(with(Some("enviroment")))
            .unwrap()
            .unwrap_err();
        assert!(wrong.contains("\"enviroment\""), "{wrong}");
        // A direct host still selects the direct source when no word is given.
        let direct = SharedTerminalSource::read(|name: &str| match name {
            "PLATINUM_ENVIRONMENT_HOST_URL" => Some("http://h".into()),
            _ => None,
        });
        assert_eq!(
            direct.unwrap().unwrap_err(),
            "PLATINUM_ENVIRONMENT_HOST_TOKEN_FILE is not set"
        );
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("platinum-st-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
