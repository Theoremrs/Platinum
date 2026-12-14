//! The shared pane's cells as GPUI text, and Platinum's theme tokens as the
//! workbench's colours.
//!
//! The web root maps its page palette to the workbench roles (`theme_of`,
//! `process_styles`); this does the same from the GPUI Kit theme, so the pane
//! follows Platinum's appearance. GPUI Kit themes name the eight ANSI hues and
//! their light variants, so the sixteen ANSI colours are the theme's own rather
//! than derived from other roles.

use gpui_kit::{Hsla, Rgba};
use ratatui::buffer::{Buffer, CellWidth as _};
use ratatui::style::{Color, Modifier, Style};
use theorem_workbench_core::Theme;
use theorem_workbench_vt::Palette;

/// The theme tokens the pane is coloured from, copied out of the GPUI Kit theme
/// so this module needs no window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    pub primary: Hsla,
    pub ring: Hsla,
    pub popover: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub info: Hsla,
    /// Black through white, then their light variants (ANSI 0-7, 8-15).
    pub hues: [Hsla; 6],
    pub hues_light: [Hsla; 6],
}

impl Tokens {
    pub fn of(theme: &gpui_kit::component::ThemeColor) -> Self {
        Self {
            background: theme.background,
            foreground: theme.foreground,
            muted: theme.muted,
            muted_foreground: theme.muted_foreground,
            border: theme.border,
            selection: theme.selection,
            primary: theme.primary,
            ring: theme.ring,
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
        }
    }

    /// The sixteen ANSI colours: black is the muted surface, white the text; the
    /// bright eight are the theme's light hues, with the muted text for bright
    /// black, so a program that tells bright from normal keeps the difference.
    pub fn ansi(&self) -> [Hsla; 16] {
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

    /// A token as an opaque terminal colour, laid over the background.
    fn rgb(&self, color: Hsla) -> Color {
        to_color(color, self.background)
    }

    /// The VT palette the Shell pane is registered with.
    pub fn palette(&self) -> Palette {
        let ansi = self.ansi().map(|c| self.rgb(c));
        Palette {
            fg: self.rgb(self.foreground),
            bg: self.rgb(self.background),
            ansi,
            selection: Style::new().bg(self.rgb(self.selection)),
            search_match: Style::new()
                .fg(self.rgb(self.primary))
                .add_modifier(Modifier::UNDERLINED),
            search_current: Style::new()
                .fg(self.rgb(self.primary))
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        }
    }

    /// The workbench roles the pane's chrome is drawn with (chooser, notices, status).
    pub fn theme(&self) -> Theme {
        let c = |h: Hsla| self.rgb(h);
        let fg = |h: Hsla| Style::new().fg(c(h));
        let tint = |h: Hsla, t: f32| {
            Style::new()
                .fg(c(self.foreground))
                .bg(c(mix(self.background, h, t)))
        };
        let mark = fg(self.primary).add_modifier(Modifier::BOLD);
        let chosen = fg(self.foreground).add_modifier(Modifier::BOLD);
        let filled = Style::new()
            .fg(c(self.background))
            .bg(c(self.ring))
            .add_modifier(Modifier::BOLD);
        let [_, green, yellow, blue, magenta, cyan] = self.hues;
        let theme = Theme::chrome(
            Style::new().fg(c(self.foreground)).bg(c(self.background)),
            fg(self.foreground),
            fg(self.muted_foreground),
            fg(self.border),
            mark,
            chosen,
        )
        .with_state(fg(self.danger), fg(self.warning), fg(self.success))
        .with_diff(
            tint(self.success, 0.15),
            tint(self.danger, 0.15),
            tint(self.success, 0.3),
            tint(self.danger, 0.3),
        )
        .with_syntax(
            fg(magenta).add_modifier(Modifier::BOLD),
            fg(green),
            fg(yellow),
            fg(self.muted_foreground).add_modifier(Modifier::ITALIC),
            fg(blue).add_modifier(Modifier::BOLD),
            fg(cyan),
        )
        .with_ansi(self.ansi().map(c))
        .with_popup(
            Style::new().fg(c(self.foreground)).bg(c(self.popover)),
            mark.bg(c(self.popover)),
        )
        .with_search(
            fg(self.primary).add_modifier(Modifier::UNDERLINED),
            mark.add_modifier(Modifier::UNDERLINED),
        );
        Theme {
            selection: Style::new().fg(c(self.foreground)).bg(c(self.selection)),
            caret: filled,
            field_focus: filled,
            control: filled,
            hunk_current: mark,
            info: fg(self.info),
            ..theme
        }
    }

    /// What a cell's colour is on screen: the VT view has already resolved the
    /// palette, so most cells are RGB; the rest fall back to the theme.
    pub fn resolve(&self, color: Color, default: Hsla) -> Hsla {
        let ansi = self.ansi();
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

    fn tokens() -> Tokens {
        let grey = |l: f32| Hsla {
            h: 0.0,
            s: 0.0,
            l,
            a: 1.0,
        };
        let hue = |h: f32, l: f32| Hsla {
            h,
            s: 0.7,
            l,
            a: 1.0,
        };
        Tokens {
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
            popover: grey(0.15),
            danger: hue(0.0, 0.5),
            warning: hue(0.12, 0.5),
            success: hue(0.33, 0.5),
            info: hue(0.55, 0.5),
            hues: [0.0, 0.33, 0.15, 0.6, 0.83, 0.5].map(|h| hue(h, 0.5)),
            hues_light: [0.0, 0.33, 0.15, 0.6, 0.83, 0.5].map(|h| hue(h, 0.7)),
        }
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
        let opaque: Rgba = t.selection.opacity(1.0).into();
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
        let t = tokens();
        let ansi = t.ansi();
        assert_eq!(ansi[1], t.hues[0]);
        assert_eq!(ansi[9], t.hues_light[0]);
        assert_eq!(ansi[0], t.muted);
        assert_eq!(ansi[15], t.foreground);
        assert_eq!(t.resolve(Color::Indexed(4), t.foreground), t.hues[3]);
        assert_eq!(
            t.resolve(Color::Indexed(196), t.foreground),
            from_rgb(255, 0, 0)
        );
        assert_eq!(
            t.resolve(Color::Indexed(244), t.foreground),
            from_rgb(128, 128, 128)
        );
    }
}
