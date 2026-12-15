//! The shared pane's cells as GPUI text, and Platinum's theme as the workbench's
//! colours.
//!
//! The workbench names its colours by role (`theorem_workbench_host::Palette`):
//! the web page fills the roles from its own palette; this fills them from the
//! GPUI Kit theme, so the pane is drawn in Platinum's appearance. From the roles,
//! `theorem_workbench_host` derives the ANSI colours, the core `Theme` and the
//! process pane's VT colours exactly as it does for the web terminal, so one
//! theme means one terminal in both hosts.
//!
//! The roles come from the theme's semantic tokens (text, surfaces, state), its
//! ANSI hues (GPUI Kit names all eight and their light variants), and its
//! syntax highlighting, so code in a program's output reads as it does in
//! Platinum's editor.

use gpui_kit::{Hsla, Rgba};
use ratatui::buffer::{Buffer, CellWidth as _};
use ratatui::style::{Color, Modifier};
use theorem_workbench_core::Theme;
use theorem_workbench_host::palette::{Palette, ansi_of, process_palette, theme_of};

/// A syntax colour the theme's highlighting names, when it names one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Syntax {
    pub keyword: Option<Hsla>,
    pub string: Option<Hsla>,
    pub number: Option<Hsla>,
    pub function: Option<Hsla>,
    pub variable: Option<Hsla>,
    pub type_: Option<Hsla>,
    pub tag: Option<Hsla>,
    pub comment: Option<Hsla>,
}

impl Syntax {
    fn of(colors: &gpui_kit::component::highlighter::SyntaxColors) -> Self {
        let color = |name: &str| colors.style(name).and_then(|style| style.color);
        Self {
            keyword: color("keyword"),
            string: color("string"),
            number: color("number"),
            function: color("function"),
            variable: color("variable"),
            type_: color("type"),
            tag: color("tag"),
            comment: color("comment"),
        }
    }
}

/// The GPUI Kit theme tokens the pane's colours come from, copied out of the
/// theme so the mapping needs no window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeTokens {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    pub primary: Hsla,
    pub ring: Hsla,
    pub caret: Hsla,
    pub link: Hsla,
    pub popover: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub info: Hsla,
    /// Red, green, yellow, blue, magenta, cyan (ANSI 1-6), then their light
    /// variants (ANSI 9-14).
    pub hues: [Hsla; 6],
    pub hues_light: [Hsla; 6],
    pub syntax: Syntax,
}

impl ThemeTokens {
    pub fn of(theme: &gpui_kit::component::Theme) -> Self {
        Self {
            background: theme.background,
            foreground: theme.foreground,
            muted: theme.muted,
            muted_foreground: theme.muted_foreground,
            border: theme.border,
            selection: theme.selection,
            primary: theme.primary,
            ring: theme.ring,
            caret: theme.caret,
            link: theme.link,
            popover: theme.popover,
            danger: theme.danger,
            warning: theme.warning,
            success: theme.success,
            info: theme.info,
            hues: [
                theme.red,
                theme.green,
                theme.yellow,
                theme.blue,
                theme.magenta,
                theme.cyan,
            ],
            hues_light: [
                theme.red_light,
                theme.green_light,
                theme.yellow_light,
                theme.blue_light,
                theme.magenta_light,
                theme.cyan_light,
            ],
            syntax: Syntax::of(&theme.highlight_theme.style.syntax),
        }
    }

    /// The sixteen ANSI colours as the theme names them: black the muted
    /// surface, white the text; bright black the muted text, the bright hues the
    /// theme's light ones, bright white the text.
    fn ansi(&self) -> [Hsla; 16] {
        let [red, green, yellow, blue, magenta, cyan] = self.hues;
        let [lred, lgreen, lyellow, lblue, lmagenta, lcyan] = self.hues_light;
        [
            self.muted,
            red,
            green,
            yellow,
            blue,
            magenta,
            cyan,
            self.foreground,
            self.muted_foreground,
            lred,
            lgreen,
            lyellow,
            lblue,
            lmagenta,
            lcyan,
            self.foreground,
        ]
    }

    /// The workbench's colour roles from the theme. A translucent token is laid
    /// over the background, as GPUI draws it there.
    pub fn roles(&self) -> Palette {
        let c = |h: Hsla| to_color(h, self.background);
        let tint = |h: Hsla, t: f32| c(mix(self.background, h, t));
        let [red, green, yellow, blue, magenta, cyan] = self.hues;
        let syntax = |named: Option<Hsla>, otherwise: Hsla| c(named.unwrap_or(otherwise));
        let s = self.syntax;
        Palette {
            bg: c(self.background),
            raised: c(self.popover),
            line: c(self.border),
            ink: c(self.foreground),
            bright: c(self.foreground),
            muted: c(self.muted_foreground),
            idle: c(self.muted_foreground),
            sage: c(self.caret),
            gold: c(yellow),
            error: c(self.danger),
            removed_line: tint(self.danger, 0.15),
            added_line: tint(self.success, 0.15),
            removed_words: tint(self.danger, 0.3),
            added_words: tint(self.success, 0.3),
            comment_on_words: c(self.muted_foreground),
            heading: c(self.foreground),
            accent: c(self.primary),
            focus: c(self.ring),
            mark: c(self.primary),
            selection: c(self.selection),
            disabled: c(self.muted_foreground),
            deep: c(self.muted),
            warning: c(self.warning),
            success: c(self.success),
            link: c(self.link),
            approval: c(self.warning),
            syntax_keyword: syntax(s.keyword, magenta),
            syntax_string: syntax(s.string, green),
            syntax_number: syntax(s.number, yellow),
            syntax_function: syntax(s.function, blue),
            syntax_variable: syntax(s.variable, cyan),
            syntax_type: syntax(s.type_, yellow),
            syntax_tag: syntax(s.tag, red),
            syntax_comment: syntax(s.comment, self.muted_foreground),
            canvas: None,
            selected_row: None,
            completed_ink: None,
            info: Some(c(self.info)),
            text_disabled: None,
            diff_added_mark: Some(c(self.success)),
            diff_removed_mark: Some(c(self.danger)),
            cursor: Some(c(self.caret)),
            ansi: self.ansi().map(|h| Some(c(h))),
            call: None,
            call_ink: None,
        }
    }
}

/// The pane's colours for one theme: the roles, and what the shared host crate
/// derives from them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub background: Hsla,
    pub foreground: Hsla,
    roles: Palette,
    /// The sixteen ANSI colours as the workbench resolved them.
    ansi: [Hsla; 16],
}

impl Tokens {
    pub fn of(theme: &gpui_kit::component::Theme) -> Self {
        Self::from_tokens(&ThemeTokens::of(theme))
    }

    pub fn from_tokens(tokens: &ThemeTokens) -> Self {
        let roles = tokens.roles();
        Self {
            background: hsla(roles.bg),
            foreground: hsla(roles.ink),
            ansi: ansi_of(&roles).map(hsla),
            roles,
        }
    }

    pub fn roles(&self) -> &Palette {
        &self.roles
    }

    /// The VT palette the Shell pane is registered with. The pane reads the
    /// workbench theme over it at every draw, so a theme change reaches a running
    /// program's colours at the next frame.
    pub fn palette(&self) -> theorem_workbench_vt::Palette {
        process_palette(&self.roles)
    }

    /// The workbench roles the pane is drawn with: chrome, notices, status, and
    /// the program's colours.
    pub fn theme(&self) -> Theme {
        theme_of(&self.roles)
    }

    /// What a cell's colour is on screen: the VT view has already resolved the
    /// palette, so most cells are RGB; the rest fall back to the theme.
    pub fn resolve(&self, color: Color, default: Hsla) -> Hsla {
        let ansi = &self.ansi;
        match color {
            Color::Reset => default,
            Color::Rgb(r, g, b) => from_rgb(r, g, b),
            Color::Indexed(i) if i < 16 => ansi[usize::from(i)],
            Color::Indexed(i) => {
                let (r, g, b) = xterm_256(i);
                from_rgb(r, g, b)
            }
            Color::Black => ansi[0],
            Color::Red => ansi[1],
            Color::Green => ansi[2],
            Color::Yellow => ansi[3],
            Color::Blue => ansi[4],
            Color::Magenta => ansi[5],
            Color::Cyan => ansi[6],
            Color::Gray => ansi[7],
            Color::DarkGray => ansi[8],
            Color::LightRed => ansi[9],
            Color::LightGreen => ansi[10],
            Color::LightYellow => ansi[11],
            Color::LightBlue => ansi[12],
            Color::LightMagenta => ansi[13],
            Color::LightCyan => ansi[14],
            Color::White => ansi[15],
        }
    }
}

/// A workbench colour as GPUI's. Every role is RGB; a named colour (which no
/// role is) would be black.
fn hsla(color: Color) -> Hsla {
    match color {
        Color::Rgb(r, g, b) => from_rgb(r, g, b),
        _ => from_rgb(0, 0, 0),
    }
}

/// One stretch of a row in one style; `len` counts UTF-8 bytes of the row's text.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub len: usize,
    pub fg: Hsla,
    pub bg: Hsla,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Run {
    fn same_style(&self, other: &Self) -> bool {
        (
            self.fg,
            self.bg,
            self.bold,
            self.italic,
            self.underline,
            self.strike,
        ) == (
            other.fg,
            other.bg,
            other.bold,
            other.italic,
            other.underline,
            other.strike,
        )
    }
}

/// One row of cells as text and its runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub text: String,
    pub runs: Vec<Run>,
}

/// The buffer's rows. A wide glyph covers the cells after it, so those are not
/// drawn again; a blank cell is a space, so every row is exactly as wide as the grid.
pub fn rows(buf: &Buffer, tokens: &Tokens) -> Vec<Row> {
    let area = buf.area;
    let mut out = Vec::with_capacity(usize::from(area.height));
    for y in area.top()..area.bottom() {
        let mut row = Row {
            text: String::with_capacity(usize::from(area.width)),
            runs: Vec::new(),
        };
        let mut x = area.left();
        while x < area.right() {
            let cell = &buf[(x, y)];
            let width = cell.cell_width().max(1);
            x += width;
            let symbol = match cell.symbol() {
                "" => " ",
                s => s,
            };
            let mut fg = tokens.resolve(cell.fg, tokens.foreground);
            let mut bg = tokens.resolve(cell.bg, tokens.background);
            let m = cell.modifier;
            if m.contains(Modifier::REVERSED) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if m.contains(Modifier::DIM) {
                fg = mix(bg, fg, 0.6);
            }
            if m.contains(Modifier::HIDDEN) {
                fg = bg;
            }
            let run = Run {
                len: symbol.len(),
                fg,
                bg,
                bold: m.contains(Modifier::BOLD),
                italic: m.contains(Modifier::ITALIC),
                underline: m.contains(Modifier::UNDERLINED),
                strike: m.contains(Modifier::CROSSED_OUT),
            };
            row.text.push_str(symbol);
            match row.runs.last_mut() {
                Some(last) if last.same_style(&run) => last.len += run.len,
                _ => row.runs.push(run),
            }
        }
        out.push(row);
    }
    out
}

fn to_color(color: Hsla, over: Hsla) -> Color {
    let top: Rgba = color.into();
    let under: Rgba = over.into();
    let channel = |a: f32, b: f32| ((a * top.a + b * (1.0 - top.a)) * 255.0).round() as u8;
    Color::Rgb(
        channel(top.r, under.r),
        channel(top.g, under.g),
        channel(top.b, under.b),
    )
}

fn from_rgb(r: u8, g: u8, b: u8) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
    .into()
}

/// `from` carried `t` of the way to `to`, in RGB.
fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let a: Rgba = from.into();
    let b: Rgba = to.into();
    let at = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: at(a.r, b.r),
        g: at(a.g, b.g),
        b: at(a.b, b.b),
        a: 1.0,
    }
    .into()
}

/// The xterm 256-colour cube and grey ramp (indices 16-255).
fn xterm_256(i: u8) -> (u8, u8, u8) {
    if i >= 232 {
        let grey = 8 + (i - 232) * 10;
        return (grey, grey, grey);
    }
    let cube = i - 16;
    let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
    (level(cube / 36), level((cube % 36) / 6), level(cube % 6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    fn grey(l: f32) -> Hsla {
        Hsla {
            h: 0.0,
            s: 0.0,
            l,
            a: 1.0,
        }
    }

    fn hue(h: f32, l: f32) -> Hsla {
        Hsla {
            h,
            s: 0.7,
            l,
            a: 1.0,
        }
    }

    fn theme_tokens() -> ThemeTokens {
        ThemeTokens {
            background: grey(0.1),
            foreground: grey(0.9),
            muted: grey(0.2),
            muted_foreground: grey(0.6),
            border: grey(0.3),
            selection: Hsla {
                a: 0.5,
                ..hue(0.6, 0.5)
            },
            primary: hue(0.6, 0.6),
            ring: hue(0.6, 0.6),
            caret: hue(0.6, 0.7),
            link: hue(0.58, 0.6),
            popover: grey(0.15),
            danger: hue(0.0, 0.5),
            warning: hue(0.12, 0.5),
            success: hue(0.33, 0.5),
            info: hue(0.55, 0.5),
            hues: [0.0, 0.33, 0.15, 0.6, 0.83, 0.5].map(|h| hue(h, 0.5)),
            hues_light: [0.0, 0.33, 0.15, 0.6, 0.83, 0.5].map(|h| hue(h, 0.7)),
            syntax: Syntax::default(),
        }
    }

    fn tokens() -> Tokens {
        Tokens::from_tokens(&theme_tokens())
    }

    /// A token as the pane draws it: laid over the background, in 8-bit RGB.
    fn drawn(t: &ThemeTokens, h: Hsla) -> Hsla {
        hsla(to_color(h, t.background))
    }

    #[test]
    fn a_row_is_the_grid_wide_and_runs_merge_by_style() {
        let t = tokens();
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
        buf.set_string(0, 0, "ab", Style::new().fg(Color::Rgb(255, 0, 0)));
        buf.set_string(2, 0, "cd", Style::new().add_modifier(Modifier::BOLD));
        let rows = rows(&buf, &t);
        assert_eq!(rows[0].text, "abcd  ");
        let lens: Vec<usize> = rows[0].runs.iter().map(|r| r.len).collect();
        assert_eq!(lens, vec![2, 2, 2]);
        assert_eq!(rows[0].runs[0].fg, from_rgb(255, 0, 0));
        assert!(rows[0].runs[1].bold);
        assert_eq!(
            rows[0].runs[2].fg, t.foreground,
            "a reset cell is the text colour"
        );
    }

    #[test]
    fn a_wide_glyph_is_drawn_once_and_keeps_the_row_aligned() {
        let t = tokens();
        let mut buf = Buffer::empty(Rect::new(0, 0, 5, 1));
        buf.set_string(0, 0, "日x", Style::new());
        let rows = rows(&buf, &t);
        assert_eq!(rows[0].text, "日x  ");
        assert_eq!(
            rows[0].runs.iter().map(|r| r.len).sum::<usize>(),
            rows[0].text.len()
        );
    }

    #[test]
    fn reverse_video_swaps_and_a_translucent_token_is_laid_over_the_background() {
        let source = theme_tokens();
        let t = tokens();
        let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
        buf.set_string(0, 0, "r", Style::new().add_modifier(Modifier::REVERSED));
        let row = &rows(&buf, &t)[0];
        assert_eq!(
            (row.runs[0].fg, row.runs[0].bg),
            (t.background, t.foreground)
        );
        let Color::Rgb(r, g, b) = t.palette().selection.bg.expect("selection fill") else {
            panic!("an RGB selection")
        };
        let opaque: Rgba = source.selection.opacity(1.0).into();
        assert_ne!(
            (r, g, b),
            (
                (opaque.r * 255.0).round() as u8,
                (opaque.g * 255.0).round() as u8,
                (opaque.b * 255.0).round() as u8
            ),
            "half-transparent selection is blended, not taken as opaque"
        );
    }

    #[test]
    fn the_sixteen_ansi_colours_are_the_theme_hues() {
        let source = theme_tokens();
        let t = tokens();
        assert_eq!(
            t.resolve(Color::Red, t.foreground),
            drawn(&source, source.hues[0])
        );
        assert_eq!(
            t.resolve(Color::LightRed, t.foreground),
            drawn(&source, source.hues_light[0])
        );
        assert_eq!(
            t.resolve(Color::Black, t.foreground),
            drawn(&source, source.muted)
        );
        assert_eq!(t.resolve(Color::White, t.foreground), t.foreground);
        assert_eq!(
            t.resolve(Color::Indexed(4), t.foreground),
            drawn(&source, source.hues[3])
        );
        assert_eq!(
            t.resolve(Color::Indexed(196), t.foreground),
            from_rgb(255, 0, 0)
        );
        assert_eq!(
            t.resolve(Color::Indexed(244), t.foreground),
            from_rgb(128, 128, 128)
        );
    }

    #[test]
    fn the_workbench_roles_are_the_theme_tokens() {
        let source = theme_tokens();
        let t = tokens();
        let c = |h: Hsla| to_color(h, source.background);
        let roles = t.roles();
        assert_eq!(roles.bg, c(source.background));
        assert_eq!(roles.ink, c(source.foreground));
        assert_eq!(roles.error, c(source.danger));
        assert_eq!(roles.accent, c(source.primary));
        assert_eq!(roles.link, c(source.link));
        assert_eq!(roles.cursor(), c(source.caret));
        // The core theme and the process colours come from the shared derivation.
        let theme = t.theme();
        assert_eq!(theme.ansi, ansi_of(roles));
        assert_eq!(theme.error, Style::new().fg(c(source.danger)));
        let vt = t.palette();
        assert_eq!((vt.fg, vt.bg), (roles.ink, roles.bg));
        assert_eq!(vt.ansi, ansi_of(roles));
    }

    #[test]
    fn code_takes_the_theme_highlighting_and_falls_back_to_its_hues() {
        let plain = theme_tokens();
        let c = |h: Hsla| to_color(h, plain.background);
        let roles = Tokens::from_tokens(&plain).roles;
        assert_eq!(
            roles.syntax_keyword,
            c(plain.hues[4]),
            "magenta without highlighting"
        );
        assert_eq!(roles.syntax_comment, c(plain.muted_foreground));
        let keyword = hue(0.9, 0.65);
        let comment = grey(0.45);
        let highlighted = ThemeTokens {
            syntax: Syntax {
                keyword: Some(keyword),
                comment: Some(comment),
                ..Syntax::default()
            },
            ..plain
        };
        let tokens = Tokens::from_tokens(&highlighted);
        assert_eq!(tokens.roles.syntax_keyword, c(keyword));
        assert_eq!(tokens.roles.syntax_comment, c(comment));
        assert_eq!(
            tokens.theme().syntax_keyword,
            Style::new().fg(c(keyword)).add_modifier(Modifier::BOLD)
        );
        assert_ne!(
            tokens,
            Tokens::from_tokens(&plain),
            "a new theme is new colours"
        );
    }
}
