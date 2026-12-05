//! Entry point for Platinum Desktop 1.0 (browser-free native workbench).

use gpui_kit::{
    AppContext as _, IntoElement, ParentElement as _, Render, Styled as _, Window, WindowOptions,
    component::ActiveTheme as _, div,
};

struct BootstrapShell;

impl Render for BootstrapShell {
    fn render(&mut self, _: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .p_4()
            .child("Platinum Desktop 1.0")
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| BootstrapShell)
            })
            .expect("open Platinum Desktop window");
        });
}
