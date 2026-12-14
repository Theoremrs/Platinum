//! Detached native GPUI window (`DetachedBrowserWindow`) and direct CoreVideo
//! surface builder (`build_direct_gpui_surface`) sharing canonical Ladybird state
//! with [`PresenceBrowserView`] without reloading (`PTL-AT-11`, `GPU-AT-03-presence`).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};
#[cfg(target_os = "macos")]
use gpui_kit::surface as gpui_surface;
use gpui_kit::{
    Bounds, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseUpEvent, ObjectFit, ParentElement as _, Render,
    RenderImage, ScrollEvent, Styled, StyledImage as _, Window, div, img,
    prelude::FluentBuilder as _, size,
};
#[cfg(target_os = "macos")]
use gpui_kit::{DevicePixels, SurfaceAlpha, SurfaceMetadata, SurfaceRelease, SurfaceRowOrder};

use super::{EndToEndFrameTelemetry, PresenceBrowserView};

/// Build a GPUI `Surface` element for a leased macOS IOSurface-backed `CVPixelBuffer`.
///
/// Carries both `leased.presented_size_px` (excluding Ladybird's backing-store resize slack)
/// and `leased.lease_guard` (`Surface::release(...)`), so the GPU renderer holds a strong
/// reference until the Metal command buffer finishes reading the surface (`LB-01`).
#[cfg(target_os = "macos")]
pub(super) fn build_direct_gpui_surface(
    leased: &platinum_ladybird::LeasedCvPixelBuffer,
    object_fit: ObjectFit,
) -> impl IntoElement {
    let (width, height) = leased.presented_size_px;
    let content = Bounds::new(
        gpui_kit::point(DevicePixels(0), DevicePixels(0)),
        size(DevicePixels(width as i32), DevicePixels(height as i32)),
    );
    let release: SurfaceRelease = leased.lease_guard.clone();
    gpui_surface(leased.pixel_buffer.clone())
        .metadata(SurfaceMetadata {
            row_order: SurfaceRowOrder::TopDown,
            alpha: SurfaceAlpha::Premultiplied,
            content: Some(content),
        })
        .release(release)
        .w_full()
        .h_full()
        .object_fit(object_fit)
}

/// Lock-free-to-GPUI snapshot mirrored into [`DetachedBrowserWindow`] so opening or
/// rendering the detached OS window synchronously during a [`PresenceBrowserView`]
/// update can never trigger GPUI entity re-entrancy.
#[derive(Clone, Default)]
pub(super) struct DetachedViewportSnapshot {
    pub page_title: String,
    pub page_url: String,
    pub rendered_frame: Option<Arc<RenderImage>>,
    pub end_to_end_telemetry: Option<EndToEndFrameTelemetry>,
    pub mode_label: String,
    #[cfg(target_os = "macos")]
    pub direct_surface: Option<platinum_ladybird::LeasedCvPixelBuffer>,
}

/// Real detached native GPUI window hosting the SAME live Ladybird page without reload
/// (`PTL-AT-11`, `TR-PTL-13`). Shares canonical state with [`PresenceBrowserView`].
pub struct DetachedBrowserWindow {
    parent: Entity<PresenceBrowserView>,
    snapshot: Rc<RefCell<DetachedViewportSnapshot>>,
    focus_handle: FocusHandle,
}

impl DetachedBrowserWindow {
    pub(super) fn new(
        parent: Entity<PresenceBrowserView>,
        snapshot: Rc<RefCell<DetachedViewportSnapshot>>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&parent, |_, _, cx| cx.notify()).detach();
        Self {
            parent,
            snapshot,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for DetachedBrowserWindow {
    fn focus_handle(&self, _cx: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DetachedBrowserWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let parent = self.parent.clone();
        let parent_mouse_down = self.parent.clone();
        let parent_mouse_up = self.parent.clone();
        let parent_scroll = self.parent.clone();
        let parent_key = self.parent.clone();
        let focus_on_click = self.focus_handle.clone();

        let snap = self.snapshot.borrow().clone();
        let title = snap.page_title;
        let url = snap.page_url;
        let frame_img = snap.rendered_frame;
        let telemetry = snap.end_to_end_telemetry;
        let mode_label = snap.mode_label;
        #[cfg(target_os = "macos")]
        let direct_surface = snap.direct_surface;

        v_flex()
            .id("platinum-detached-browser-window")
            .track_focus(&self.focus_handle)
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    window.remove_window();
                    parent_key.update(cx, |view, cx| {
                        view.detached_window = None;
                        let _ = view.move_page_pane_detached(false, cx);
                    });
                    return;
                }
                let ev_clone = ev.clone();
                parent_key.update(cx, |view, cx| {
                    view.forward_viewport_key_down(&ev_clone, true, cx);
                });
            })
            .size_full()
            .bg(theme.background)
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Detached canonical viewport · {mode_label}")),
                            ),
                    )
                    .child(
                        Button::new("ptl-detached-dock-btn")
                            .xsmall()
                            .outline()
                            .label("Dock Back to Pane")
                            .on_click(move |_, window, cx| {
                                window.remove_window();
                                parent.update(cx, |view, cx| {
                                    view.detached_window = None;
                                    let _ = view.move_page_pane_detached(false, cx);
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(url),
            )
            .child(
                div()
                    .id("ptl-detached-ladybird-viewport")
                    .flex_1()
                    .w_full()
                    .rounded_md()
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                        window.focus(&focus_on_click, cx);
                        let pos = ev.position;
                        let win_size = window.viewport_size();
                        parent_mouse_down.update(cx, |view, cx| {
                            view.forward_viewport_mouse_button(
                                true,
                                (f32::from(pos.x), f32::from(pos.y)),
                                (f32::from(win_size.width), f32::from(win_size.height)),
                                true,
                                cx,
                            );
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |ev: &MouseUpEvent, window, cx| {
                        let pos = ev.position;
                        let win_size = window.viewport_size();
                        parent_mouse_up.update(cx, |view, cx| {
                            view.forward_viewport_mouse_button(
                                false,
                                (f32::from(pos.x), f32::from(pos.y)),
                                (f32::from(win_size.width), f32::from(win_size.height)),
                                true,
                                cx,
                            );
                        });
                    })
                    .on_scroll(move |ev: &ScrollEvent, window, cx| {
                        let ev_clone = ev.clone();
                        let win_size = window.viewport_size();
                        parent_scroll.update(cx, |view, cx| {
                            view.forward_viewport_scroll(
                                &ev_clone,
                                (f32::from(win_size.width), f32::from(win_size.height)),
                                true,
                                cx,
                            );
                        });
                    })
                    .map(|el| {
                        #[cfg(target_os = "macos")]
                        if let Some(leased) = direct_surface {
                            return el
                                .child(build_direct_gpui_surface(&leased, ObjectFit::Contain));
                        }
                        if let Some(rimg) = frame_img {
                            el.child(img(rimg).w_full().h_full().object_fit(ObjectFit::Contain))
                        } else {
                            el.child(
                                div()
                                    .p_3()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Awaiting live Ladybird frame..."),
                            )
                        }
                    }),
            )
            .when_some(telemetry, |root, tel| {
                root.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tel.summary_caption()),
                )
            })
    }
}
