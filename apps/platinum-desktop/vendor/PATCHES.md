# Vendored GPUI patches

`gpui-pre` and `gpui-pre-apple` are vendored from crates.io at **0.3.15**, the
exact family GPUI Kit 0.12.0 pins (both crates are snapshots of
`zed-industries/zed@a36d485`; Apache-2.0). The workspace `Cargo.toml` replaces
them for every dependent through `[patch.crates-io]`; `vendor/` is excluded
from the workspace so they stay dependencies.

`gpui-pre-apple` carries its own copy of the gpui sources it runs cbindgen over
(`gpui-pre-apple/vendor/gpui/src`). Every patch to `gpui-pre/src/scene.rs` or
`gpui-pre/src/window.rs` is applied byte-for-byte to that copy too; the two
`window.rs` files differ only in the upstream AccessKit packaging lines (line 1
and `accesskit::TreeInfo` versus `accesskit::Tree`), which predate these
patches.

Every patched region is marked `THEOREM PATCH (<requirement>)` in the source.
Lines marked `Modified for gpui-pre` are the upstream packager's, not ours.

The custom pass contract follows the shape published in the Thinking Sand
proposal for a per-backend GPUI pass hook,
<https://github.com/zed-industries/zed/discussions/66371>. It is an independent
implementation of that published contract: no code from the proposal or its
engine is included.

## Patches

| File | Requirement | Change and reason |
| --- | --- | --- |
| `gpui-pre-apple/src/text_system.rs` | LB-01 | `test_layout_line_breaks_ligatures_between_runs` reads a Zed font at run time and is ignored, because the published crate does not ship the asset its `include_bytes!` named and the lib tests did not compile. |
| `gpui-pre/src/scene.rs`, `gpui-pre-apple/vendor/gpui/src/scene.rs` | GPU-001, GPU-005 | `PaintSurface.image_buffer` becomes optional and the surface gains `custom: Option<CustomSurface>` (a platform-neutral `Arc<dyn Any + Send + Sync>` payload) and `backdrop: Option<BackdropMaterial>`. `BackdropMaterial` (blur radius, refraction, bezel, corner radius, tint, edge light) clamps itself to finite, bounded values. A backdrop surface's ordering bounds are dilated by its sample margin, so anything painted later that overlaps what it samples is drawn after it. |
| `gpui-pre/src/window.rs`, `gpui-pre-apple/vendor/gpui/src/window.rs` | GPU-001, GPU-005 | `Window::paint_custom(bounds, CustomSurface)` and `Window::paint_backdrop(bounds, BackdropMaterial)` insert snapped surfaces with the current content mask and draw order; `paint_backdrop` scales the material's lengths to device pixels. `paint_surface` is unchanged in behavior. |
| `gpui-pre-apple/src/custom_pass.rs` (new) | GPU-001, GPU-002, GPU-005, GPU-007, GPU-008 | The Metal side of the contract: `MetalPass` (encode into a command buffer on GPUI's device and queue, return a premultiplied texture), `MetalFrame`, `MetalSurface`, a host registry of trusted pass types, `LIMITS`, `RenderDiagnostic`s, process-wide counters (`stats()`), renderer identities (device and queue addresses), resident backdrop bytes, and opt-in frame timing and present events. |
| `gpui-pre/src/window.rs`, `gpui-pre-apple/vendor/gpui/src/window.rs` | GPU-008 | `Window::present_if_needed` is also compiled with `test-support` (upstream: profiler tests only), so a headless driver can send a drawn frame to the renderer the way the platform frame callback does, without the readback `capture_screenshot` makes. No release build compiles it. |
| `gpui-pre-apple/src/gpui_apple.rs` | GPU-001 | Exposes `custom_pass` and re-exports the pass contract. |
| `gpui-pre-apple/src/metal_renderer.rs` | GPU-001, GPU-002, GPU-005, GPU-007, GPU-008 | Custom passes: payloads that are not `MetalSurface`, unregistered pass types, empty or oversized surfaces and passes past the per-frame budget are dropped with a diagnostic before the pass is asked to encode. Accepted passes encode once per frame (deduplicated; every surface carrying the pass composites the texture that this renderer's `encode` call returned, so a pass shared by two windows never hands one renderer the other's texture) into one extra command buffer on the renderer's queue, committed before the frame's own. The command buffer is created only when a pass asks for it (`MetalFrame::command_buffer`), so a frame whose passes have nothing new to draw, or a scene with no custom surface, creates and commits none. The frame composites each pass texture (`BGRA8Unorm`, `RGBA8Unorm` or `RGBA16Float`) premultiplied at the surface's bounds, content mask and draw order; the completion handlers retain passes and textures until the GPU finishes. Backdrops: the frame is split at each sampled backdrop; the opaque pre-pass draws only the current segment's quads, so a capture never contains anything painted after the material; the region under the material plus its margin is blitted into a cached, bounded texture, blurred with a capped separable Gaussian and composited refracted by its rounded-rectangle distance field, tinted and edge-lit, then a new pass loads color and continues. A drawable is made readable only in frames that draw a backdrop. Unreadable targets, oversized regions, regions over native views, materials past the per-frame budget and texture allocation failures draw the tint only, with a diagnostic. Counters for frames, passes, command buffers, composites, rejections, captures, captured bytes, fallbacks, splits, readbacks and CoreVideo surfaces; GPU start and end of both command buffers, CPU encode time and drawable present times when timing capture is on. The CoreVideo surface path is unchanged apart from reading the now optional buffer. |
| `gpui-pre-apple/src/shaders.metal` | GPU-001, GPU-005 | `custom_surface_vertex/fragment`, `backdrop_fullscreen_vertex`, `backdrop_blur_fragment`, `backdrop_composite_vertex/fragment`. |
| `gpui-pre-apple/build.rs` | GPU-001, GPU-005 | Exports the new shader slot enums and parameter structs through cbindgen. |
| `gpui-pre/src/scene.rs`, `gpui-pre/src/window.rs`, their `gpui-pre-apple/vendor/gpui` copies, `gpui-pre-apple/src/metal_renderer.rs`, `gpui-pre-apple/src/shaders.metal` | DL-004, GPU-005 | `BackdropMaterial` gains `outline: Option<Arc<[Point<f32>]>>`, the material's exact closed outline (at most `MAX_OUTLINE_POINTS` = 256 finite points; `clamped` drops any other), so it is `Clone` rather than `Copy`. `paint_backdrop` scales the outline to device pixels with the other lengths. The renderer passes it to the composite fragment at `BackdropInputIndex::Outline` with its length in `BackdropCompositeParams::outline_len`; the shader measures an exact polygon distance (even-odd sign) when the outline has three or more points and the rounded-rectangle distance otherwise, so glass is clipped, refracted and edge-lit on the shape the design resolved rather than on a rounded box. The rim gradient is computed only inside the rim. |

## Verification

- `cargo test --locked -p gpui-pre-apple --lib` (from `apps/platinum-desktop`)
  runs the renderer's own tests, including the upstream
  `render_core_video_surface` positive control for the CoreVideo path.
- This machine has no offline Metal compiler (`xcrun metal` is absent), and the
  debug build uses `runtime_shaders`, so shader syntax errors surface when a
  renderer is created. The host's `tests/gpu.rs` creates renderers and draws
  every new pipeline.
