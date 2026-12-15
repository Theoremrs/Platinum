//! The shared workbench model holding one Shell pane, without a renderer: the
//! same `Model` and `update` the web terminal drives, sized so the Shell pane's
//! body is exactly the cell grid Platinum has room for.
//!
//! Platinum keeps its own window chrome, so only the Shell panel is drawn; the
//! dock around it is sized away rather than drawn.

use keybinds::{KeyInput, Mods};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use theorem_workbench_core::builtin;
use theorem_workbench_core::host::HostMessage;
use theorem_workbench_core::ids::{ActionId, Actor, PanelInstanceId};
use theorem_workbench_core::keys::{KeyTable, Overrides, Platform};
use theorem_workbench_core::panel::{Button, PointerKind};
use theorem_workbench_core::registry::Capabilities;
use theorem_workbench_core::{
    DockMsg, Effect, Inbound, Model, Msg, PanelFactories, Pointer, Theme, ViewCtx, update,
};
use theorem_workbench_dock::{CellMetrics, Dock, DockConfig, Preset};
pub use theorem_workbench_host::KeyRoute;
use theorem_workbench_host::route_key;
use theorem_workbench_process::{ProcessStyles, extend_registry, register};
use theorem_workbench_vt::Palette;

/// What the Shell pane needs granted: the environment and both terminal backends.
/// The pane itself reads which backends the host lists as available.
const CAPS: [&str; 3] = ["environment", "terminal.native", "terminal.herdr"];

/// The Shell pane's model. Every method returns the effects the model emitted;
/// the caller performs them.
pub struct SharedRoot {
    model: Model,
    shell: PanelInstanceId,
    /// The grid the pane last asked for, in cells.
    grid: (u16, u16),
}

impl SharedRoot {
    /// A model with one Shell pane open and focused, in `workspace`.
    pub fn new(workspace: &str, environment: Option<&str>, nonce: &str, palette: Palette) -> Self {
        let mut factories = PanelFactories::new();
        register(&mut factories, ProcessStyles::new(palette), nonce);
        let mut registry = builtin::registry();
        extend_registry(&mut registry).expect("the shell actions register once");
        let (keys, issues) = KeyTable::build(&registry, platform(), &Overrides::default());
        debug_assert!(issues.is_empty(), "{issues:?}");
        let mut model = Model::new(registry, factories, keys, Capabilities::of(CAPS), dock());
        update(
            &mut model,
            Msg::Resize {
                area: Rect::new(0, 0, 80, 24),
                metrics: CellMetrics::new(8.0, 16.0),
            },
        );
        update(
            &mut model,
            Msg::Host(HostMessage::WorkspaceChanged {
                workspace: workspace.to_owned(),
                environment: environment.map(str::to_owned),
            }),
        );
        update(
            &mut model,
            Msg::Action {
                id: ActionId::new("shell.choose"),
                actor: Actor::Human,
            },
        );
        let shell = model
            .panel_ids()
            .find(|(_, kind)| kind.as_str() == theorem_workbench_process::KIND)
            .map(|(id, _)| id.clone())
            .expect("shell.choose opens a Shell pane");
        update(&mut model, Msg::Dock(DockMsg::FocusPanel(shell.clone())));
        update(&mut model, Msg::Focus(true));
        Self {
            model,
            shell,
            grid: (0, 0),
        }
    }

    /// The Shell pane's body in model cells, as of the last solved frame.
    pub fn body(&self) -> Rect {
        self.model
            .frame()
            .and_then(|frame| {
                frame
                    .groups
                    .iter()
                    .find(|g| g.active.as_ref().map(|a| a.0.as_str()) == Some(self.shell.as_str()))
                    .map(|g| g.body)
            })
            .unwrap_or_default()
    }

    /// Size the model so the Shell pane's body is `cols` x `rows`. The dock adds
    /// its own tab strip and borders around the body; the area grows by exactly
    /// what they take, measured rather than assumed.
    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: f32, cell_h: f32) -> Vec<Effect> {
        let cols = cols.max(2);
        let rows = rows.max(2);
        let metrics = CellMetrics::new(cell_w, cell_h);
        let mut effects = Vec::new();
        let (mut width, mut height) = (cols, rows);
        for _ in 0..8 {
            effects.extend(update(
                &mut self.model,
                Msg::Resize {
                    area: Rect::new(0, 0, width, height),
                    metrics,
                },
            ));
            let body = self.body();
            if body.width == cols && body.height == rows {
                break;
            }
            width = fit(width, body.width, cols);
            height = fit(height, body.height, rows);
        }
        self.grid = (cols, rows);
        effects
    }

    pub fn grid(&self) -> (u16, u16) {
        self.grid
    }

    /// One keystroke: `reported` as the platform names it, `positional` the chord a
    /// person meant by the key's position (Option on a Mac). Routed as the web root
    /// routes one (`theorem_workbench_host::route_key`):
    ///
    /// - a positional chord the workbench acts on wins, consumed;
    /// - an open picker, or a chord in the key table: consumed;
    /// - a bare printable key while the pane takes text: not sent as a key; the
    ///   caller delivers its text with [`Self::text`];
    /// - anything else is sent; an unresolved Ctrl, Alt or Cmd chord is passed, so
    ///   Platinum keeps its own shortcuts.
    pub fn key(
        &mut self,
        reported: Option<KeyInput>,
        positional: Option<KeyInput>,
    ) -> (KeyRoute, Vec<Effect>) {
        let route = route_key(&self.model, reported, positional);
        let effects = match route.send() {
            Some(&input) => update(&mut self.model, Msg::Key(input)),
            None => Vec::new(),
        };
        (route, effects)
    }

    /// Whether the focused pane takes typed text now (a running, attached program).
    pub fn text_entry(&self) -> bool {
        theorem_workbench_host::text_entry(&self.model)
    }

    pub fn text(&mut self, text: &str) -> Vec<Effect> {
        update(&mut self.model, Msg::Text(text.to_owned()))
    }

    pub fn paste(&mut self, text: &str) -> Vec<Effect> {
        update(&mut self.model, Msg::Paste(text.to_owned()))
    }

    pub fn focus(&mut self, focused: bool) -> Vec<Effect> {
        update(&mut self.model, Msg::Focus(focused))
    }

    pub fn inbound(&mut self, message: Inbound) -> Vec<Effect> {
        update(&mut self.model, Msg::from(message))
    }

    pub fn tick(&mut self) -> Vec<Effect> {
        update(&mut self.model, Msg::Tick)
    }

    /// A pointer event at cell (`x`, `y`) of the pane's body.
    pub fn pointer(&mut self, kind: PointerKind, x: i32, y: i32, mods: Mods) -> Vec<Effect> {
        let body = self.body();
        let at = |origin: u16, offset: i32| {
            u16::try_from((i32::from(origin) + offset).max(0)).unwrap_or(u16::MAX)
        };
        update(
            &mut self.model,
            Msg::Pointer(Pointer {
                kind,
                x: at(body.x, x),
                y: at(body.y, y),
                mods,
                clicks: 1,
            }),
        )
    }

    /// A left press, for the pane's chooser rows and selection.
    pub fn click(&mut self, x: i32, y: i32, mods: Mods) -> Vec<Effect> {
        let mut effects = self.pointer(PointerKind::Down(Button::Left), x, y, mods);
        effects.extend(self.pointer(PointerKind::Up(Button::Left), x, y, mods));
        effects
    }

    /// Whether anything changed since the last call.
    pub fn take_dirty(&mut self) -> bool {
        self.model.take_dirty()
    }

    /// The Shell pane drawn at its body's size.
    pub fn draw(&self, theme: &Theme, focused: bool) -> Buffer {
        let body = self.body();
        let area = Rect::new(0, 0, body.width, body.height);
        let mut buf = Buffer::empty(area);
        if let Some(panel) = self.model.panel(&self.shell) {
            let mut cx = ViewCtx::new(theme, self.model.workspace());
            cx.focused = focused;
            panel.view(area, &mut buf, &cx);
        }
        buf
    }
}

/// The next area size: scaled by how far the body is from the target when the body
/// is a share of the area, then stepped by the remainder.
fn fit(area: u16, body: u16, target: u16) -> u16 {
    if body == target || body == 0 {
        return area.max(target);
    }
    let scaled = (u32::from(area) * u32::from(target)).div_ceil(u32::from(body));
    let stepped = i32::from(area) + i32::from(target) - i32::from(body);
    let next = if body.abs_diff(target) > 2 {
        scaled as i32
    } else {
        stepped
    };
    u16::try_from(next.clamp(1, i32::from(u16::MAX))).unwrap_or(u16::MAX)
}

pub(crate) fn platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Mac
    } else {
        Platform::Other
    }
}

/// The Default preset with Tools unpinned, as the process pane's own tests run it,
/// so the Shell pane takes its share of the area and `resize` can fit it.
fn dock() -> Dock {
    let (dock, regions) = Dock::from_preset(DockConfig::default(), Preset::Minimal);
    let mut doc = dock.document();
    for group in [regions.tools, regions.files] {
        if let Some(group) = doc.groups.get_mut(&group) {
            group.pinned_px = None;
        }
    }
    Dock::restore(doc, DockConfig::default(), |_| true)
        .map(|(dock, _)| dock)
        .unwrap_or(dock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use keybinds::Key;
    use ratatui::style::Color;
    use theorem_workbench_core::completion::{
        Completion, CompletionPayload, Outcome, TerminalOpened,
    };
    use theorem_workbench_core::effect::{EffectBody, TerminalBackend};
    use theorem_workbench_core::host::TerminalProfileInfo;
    use theorem_workbench_core::ids::ResourceRef;
    use theorem_workbench_host::palette::{SLATE, theme_of};

    fn root() -> SharedRoot {
        let mut root = SharedRoot::new("w", Some("local"), "n1", Palette::default());
        root.resize(80, 24, 8.0, 16.0);
        root
    }

    fn text(buf: &Buffer) -> String {
        let area = buf.area;
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn listing() -> Inbound {
        Inbound::Host(HostMessage::TerminalSessions {
            workspace: "w".into(),
            profiles: vec![TerminalProfileInfo {
                id: "native".into(),
                label: "Shell".into(),
                backend: TerminalBackend::Native,
                argv: None,
                available: true,
                unavailable_reason: None,
            }],
            sessions: vec![],
            adoption: None,
        })
    }

    /// Choose the one profile and answer its open: a running shell on the grid.
    fn running(root: &mut SharedRoot) -> (Effect, TerminalOpened) {
        root.inbound(listing());
        let (_, effects) = root.key(Some(KeyInput::new(Key::Enter, Mods::NONE)), None);
        let open = effects
            .into_iter()
            .find(|e| matches!(e.body, EffectBody::TerminalOpen(_)))
            .expect("Enter on the chooser opens the profile");
        let EffectBody::TerminalOpen(asked) = &open.body else {
            unreachable!()
        };
        assert_eq!(asked.backend, TerminalBackend::Native);
        let body = root.body();
        assert_eq!(asked.cols, body.width, "the pane asks for its body's width");
        assert!(
            asked.rows > 0 && asked.rows <= body.height,
            "{asked:?} in {body:?}"
        );
        let opened = TerminalOpened {
            session: "s1".into(),
            cols: asked.cols,
            rows: asked.rows,
            backend: TerminalBackend::Native,
            stream_epoch: None,
            epoch: 1,
            program: 1,
            origin: Some("launched".into()),
            process_owned_by: Some("host".into()),
            attachment: asked.attachment.clone(),
        };
        let mut done = Completion::new(open.id, open.resource.clone(), Outcome::Accepted);
        done.payload = Some(CompletionPayload::Terminal(opened.clone()));
        root.inbound(Inbound::Completion(done));
        (open, opened)
    }

    #[test]
    fn the_shell_body_is_exactly_the_grid_asked_for() {
        let mut root = SharedRoot::new("w", None, "n1", Palette::default());
        root.resize(80, 24, 8.0, 16.0);
        for (cols, rows) in [(80, 24), (132, 43), (20, 5), (200, 60)] {
            root.resize(cols, rows, 8.0, 16.0);
            let body = root.body();
            assert_eq!((body.width, body.height), (cols, rows));
            let buf = root.draw(&Theme::plain(), true);
            assert_eq!((buf.area.width, buf.area.height), (cols, rows));
        }
    }

    #[test]
    fn the_chooser_offers_the_listed_profile_and_enter_opens_it() {
        let mut root = root();
        root.inbound(listing());
        assert!(text(&root.draw(&Theme::plain(), true)).contains("Shell"));
        let (_, opened) = running(&mut root);
        assert!(root.text_entry(), "a running shell takes typed text");
        let _ = opened;
    }

    #[test]
    fn typed_text_and_keys_become_terminal_input_and_output_is_drawn() {
        let mut root = root();
        let (_, opened) = running(&mut root);
        // A bare letter is text, delivered once by the caller.
        let (route, effects) = root.key(Some(KeyInput::new(Key::Char('l'), Mods::NONE)), None);
        assert_eq!(route, KeyRoute::Text);
        assert!(effects.is_empty());
        let mut effects = root.text("ls");
        effects.extend(root.tick());
        let typed: String = effects
            .iter()
            .filter_map(|e| match &e.body {
                EffectBody::TerminalInput(input) => Some(input.bytes.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(typed, "ls");
        // Enter is a key the pane encodes; Ctrl+C is the interrupt byte, still passed on.
        let (route, effects) = root.key(Some(KeyInput::new(Key::Enter, Mods::NONE)), None);
        assert!(route.consumed(), "{route:?}");
        let mut all = effects;
        let (route, effects) = root.key(Some(KeyInput::new(Key::Char('c'), Mods::CTRL)), None);
        assert!(matches!(route, KeyRoute::Passed(_)), "{route:?}");
        all.extend(effects);
        all.extend(root.tick());
        let bytes: String = all
            .iter()
            .filter_map(|e| match &e.body {
                EffectBody::TerminalInput(input) => Some(input.bytes.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(bytes, "\r\u{3}");

        root.inbound(Inbound::Host(HostMessage::TerminalOutput {
            resource: ResourceRef::Terminal {
                workspace: "w".into(),
                session: opened.session.clone(),
            },
            epoch: opened.epoch,
            offset: 0,
            data: base64::engine::general_purpose::STANDARD.encode("hello platinum\r\n$ "),
        }));
        root.tick();
        let screen = text(&root.draw(&Theme::plain(), true));
        assert!(screen.contains("hello platinum"), "{screen}");
        // The pane draws its own cursor: the cell after the prompt, colours swapped.
        let buf = root.draw(&Theme::plain(), true);
        let lines: Vec<&str> = screen.lines().collect();
        let row = lines
            .iter()
            .position(|line| line.contains("hello platinum"))
            .expect("the output row");
        let col = lines[row]
            .find("hello platinum")
            .expect("the output column");
        let (x, y) = (
            u16::try_from(col + 2).unwrap(),
            u16::try_from(row + 1).unwrap(),
        );
        assert_eq!(&lines[row + 1][col..], "$", "the prompt is on the next row");
        let palette = Palette::default();
        assert_eq!(buf[(x, y)].bg, palette.fg, "the cursor cell is reversed");
        assert_eq!(buf[(x + 1, y)].bg, palette.bg, "and only that cell");
        let unfocused = root.draw(&Theme::plain(), false);
        assert_eq!(unfocused[(x, y)].bg, palette.bg, "no cursor without focus");
    }

    /// The pane is registered with one palette, but a running program is drawn in
    /// whatever theme the host draws with now: changing Platinum's theme recolours
    /// output already on screen, with no restart and no re-registration.
    #[test]
    fn a_theme_change_recolours_a_running_programs_output() {
        let mut root = root();
        let (_, opened) = running(&mut root);
        root.inbound(Inbound::Host(HostMessage::TerminalOutput {
            resource: ResourceRef::Terminal {
                workspace: "w".into(),
                session: opened.session.clone(),
            },
            epoch: opened.epoch,
            offset: 0,
            data: base64::engine::general_purpose::STANDARD
                .encode("\u{1b}[31mred\u{1b}[0m plain\r\n"),
        }));
        root.tick();
        let red_cell = |theme: &Theme| {
            let buf = root.draw(theme, false);
            let area = buf.area;
            (area.top()..area.bottom())
                .flat_map(|y| (area.left()..area.right()).map(move |x| (x, y)))
                .find(|&(x, y)| {
                    buf[(x, y)].symbol() == "r"
                        && x + 2 < area.right()
                        && buf[(x + 1, y)].symbol() == "e"
                        && buf[(x + 2, y)].symbol() == "d"
                })
                .map(|at| buf[at].fg)
                .expect("the red word is on screen")
        };
        let first = SLATE;
        let mut second = SLATE;
        second.ansi[1] = Some(Color::Rgb(1, 2, 3));
        assert_eq!(
            red_cell(&theme_of(&first)),
            theme_of(&first).ansi[1],
            "drawn in the first theme's red"
        );
        assert_eq!(
            red_cell(&theme_of(&second)),
            Color::Rgb(1, 2, 3),
            "and, with the theme changed, in the second's"
        );
    }

    #[test]
    fn a_command_chord_the_pane_does_not_bind_is_left_to_platinum() {
        let mut root = root();
        running(&mut root);
        let (route, effects) = root.key(Some(KeyInput::new(Key::Char('q'), Mods::CMD)), None);
        assert!(matches!(route, KeyRoute::Passed(_)), "{route:?}");
        assert!(
            effects
                .iter()
                .all(|e| !matches!(e.body, EffectBody::TerminalInput(_))),
            "Cmd chords are never written to the program: {effects:?}"
        );
    }
}
