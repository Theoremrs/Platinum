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
patches. The copy is never compiled as Rust; cbindgen writes the shaders'
`scene.h` from it, so the `#[repr(C)]` enums the shaders read
(`SurfaceRowOrder`, `SurfaceAlpha`) must stay identical in both.

Two patch sets are carried on this one copy, and this file is the record of
both: the Design Lab's (GPU-001 to GPU-008, DL-004; first vendored in
`00e82db`) and the shared-surface patch for externally rendered views (LB-01,
PTD-027; first vendored in `6be0b81`). Both started from the same pristine
import (the two trees are byte-identical) and were merged three-way onto it on
`integration/design-lab-desktop-ladybird`; the LB-01 lane recorded its rows in
a `THEOREM-PATCH.md` beside each crate, and they are folded in here. Neither
crate is offered upstream.

The crates' `examples/` are left out of the import, and with them `gpui-pre`'s
`[[example]]` targets (`autoexamples = false` was already set); the import
also leaves out `.cargo-ok`.

Every patched region is marked `THEOREM PATCH` in the source, with its
requirement in parentheses (the LB-01 marks predate that convention and carry
none). Lines marked `Modified for gpui-pre` are the upstream packager's, not
ours.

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
| `gpui-pre/src/scene.rs`, `gpui-pre-apple/vendor/gpui/src/scene.rs` | LB-01 | `PaintSurface::corner_radii`, `PaintSurface::metadata` and `PaintSurface::release`. `SurfaceRowOrder` (`TopDown`, `BottomUp`) and `SurfaceAlpha` (`Opaque`, `Premultiplied`, `Straight`), both `#[repr(C)]`: cbindgen writes a `repr(u32)` enum as an enum plus a `uint32_t` typedef of the same name, which Metal rejects as a redefinition. `SurfaceMetadata` carries both and the content region (`Option<Bounds<DevicePixels>>`, the frame's rectangle within its buffer in memory coordinates; `None` is the whole buffer). Nothing is inferred from the buffer: the default is the whole buffer, top-down and opaque. `SurfaceRelease`, an `Arc<dyn Any + Send + Sync>` the scene holds and the renderer holds until the command buffer that read the buffer completes; dropping the last clone is the producer's release signal. Why: an externally rendered view (a browser engine's `32BGRA` `IOSurface` frames) is a `surface()` in a rounded card, and upstream said nothing about a buffer's row order or alpha and gave the producer no way to learn when the GPU had finished with a buffer. |
| `gpui-pre/src/window.rs`, `gpui-pre-apple/vendor/gpui/src/window.rs` | LB-01 | `Window::paint_surface` takes the corner radii (clamped to the bounds and scaled, as `paint_quad` does), the metadata and the release. |
| `gpui-pre/src/elements/surface.rs` | LB-01 | `Surface::metadata` and `Surface::release` builders; `paint` passes its style's corner radii (upstream ignored them, with a `TODO`) and both values on. Its object fit sizes the frame by the content region when the metadata names a non-empty one, and by the whole buffer otherwise: a browser engine pads its backing stores and paints the page in part of them, and only that part is drawn, so the region's shape decides where it fits. An empty region keeps the buffer's size here, and the renderer refuses it when it draws. |
| `gpui-pre-apple/src/shaders.metal` | LB-01 | `surface_vertex` flips the texture rows only when the surface says `SurfaceRowOrder_BottomUp`, and passes the surface's bounds, corner radii and alpha mode on. It samples only the surface's content region (its pixel rectangle within the buffer, from the metadata, or the whole buffer), using the per-surface texture size; the row order applies within the region. Both surface fragments clamp their samples to the content region inset by half a texel (`texture_clamp`), because the linear filter reads the texels around a sample and a magnified frame would otherwise blend in the stale pixels beyond its edges; for a whole buffer the clamp matches the sampler's clamp to edge. `surface_coverage` measures the bounds and radii with `quad_sdf`, and both fragments scale their alpha by it, so a surface is clipped by its content mask and its own rounded corners. `surface_bgra_fragment` samples one BGRA plane: `Opaque` forces alpha to one, `Premultiplied` divides the colours by alpha (the surface pipeline blends straight alpha), and `Straight` is drawn as sampled. YCbCr is always opaque, whatever the alpha mode says. The older 0.3.9 host's patch (repository root `vendor/gpui-pre-apple/THEOREM-PATCH.md`) assumed OpenGL's bottom-up rows and premultiplied alpha; this one draws what the producer states. |
| `gpui-pre-apple/src/metal_renderer.rs` | LB-01 | A `surfaces_bgra` pipeline with that fragment and `surface_vertex`. `draw_surfaces` picks the pipeline by pixel format: `32BGRA` is one plane, `420YpCbCr8BiPlanarFullRange` is two, and any other format returns an error naming it where upstream asserted, so the frame fails rather than the process (the contract layer refuses such frames before they reach the renderer). `plane_texture` takes the texture size, since a one-plane buffer reports no plane sizes. `SurfaceBounds` carries `corner_radii`, `row_order`, `alpha` and `content`, filled from the surface. `surface_content` decides a surface's content region in one place: the producer's region, or the whole buffer; an empty region, or one outside the buffer, fails the frame when it is drawn and is never clamped. Each surface's `release` value is collected with the frame's `CVMetalTexture`s and dropped in the command buffer's completion handler, so a producer learns its buffer is free only after the GPU's last read; receiving the next frame is not that signal. Upstream's `render_core_video_surface` fills the new `PaintSurface` fields. Tests: `render_bgra_surface_rows_in_the_producer_order`, `render_ycbcr_surface_rows_in_the_producer_order`, `render_ycbcr_surface_clipped_by_its_corners`, `render_bgra_surface_alpha_as_the_producer_says`, `render_bgra_surface_clipped_by_its_mask_and_corners`, `render_bgra_surface_samples_only_its_content`, `render_bgra_surface_never_filters_in_pixels_beyond_its_content`, `render_ycbcr_surface_never_filters_in_pixels_beyond_its_content`, `render_bgra_surface_at_one_and_two_device_pixels_per_pixel`, `render_refuses_an_unsupported_surface_format` and `surface_release_waits_for_the_gpu_to_finish_the_frame`. |
| `gpui-pre/src/scene.rs`, `gpui-pre/src/window.rs`, their `gpui-pre-apple/vendor/gpui` copies, `gpui-pre-apple/src/metal_renderer.rs` | GPU-001 with LB-01 (integration) | One `PaintSurface` carries both sets of fields: the optional CoreVideo buffer, `custom` and `backdrop` (GPU-001, GPU-005), and `corner_radii`, `metadata` and `release` (LB-01). `paint_custom` and `paint_backdrop` set no corner radii, the default metadata and no release. `draw_surfaces` composites a custom surface's pass texture, skips a surface with no buffer, and otherwise dispatches the buffer by pixel format as above; `surface_content` gives a surface without a buffer an empty region. The frame's completion handler holds the custom pass textures and the surfaces' release values together until the GPU finishes. |
| `gpui-pre-apple/src/metal_renderer.rs`, `gpui-pre-apple/src/custom_pass.rs` | GPU-005 with LB-01 (closeout step 4) | `plan_backdrops` never lets a material sample an imported frame. When a backdrop's capture region, its sample margin included, overlaps the visible part (bounds within content mask) of a surface with a CoreVideo buffer that is drawn earlier in the frame (earlier in `scene.surfaces`), the material draws its tint only, reports `RenderDiagnosticKind::BackdropOverExternalSurface` and is counted in `backdrop_fallbacks`. A buffer-backed surface comes from outside GPUI (a browser engine's frame, a screen capture, protected media) and nothing marks one safe to read, so every such surface is excluded. Custom passes are GPUI's own and stay sampleable, and a frame drawn after the material is not in the texture when it samples. The check is by bounds, so a frame hidden under later opaque GPUI content still excludes a material over it. Glass's `FallbackReason` gains no reason: `glass::resolve` picks a panel's material before the frame, and this per-frame, per-material decision is the renderer's, reported the way `BackdropOverNativeView` is. Tests, at the imported-surface path above: `backdrop_never_samples_an_imported_frame_within_its_sample_margin` and `backdrop_never_samples_an_imported_frame_beneath_it`, with the controls `backdrop_samples_gpui_content_in_the_same_place`, `backdrop_away_from_an_imported_frame_still_samples` and `backdrop_painted_before_an_imported_frame_still_samples`. |

## Verification

- `cargo test --locked -p gpui-pre-apple --lib` (from `apps/platinum-desktop`)
  runs the renderer's own tests: the upstream `render_core_video_surface`
  positive control for the CoreVideo path, and LB-01's surface tests listed
  above, which import real `IOSurface`-backed `CVPixelBuffer`s.
- This machine has no offline Metal compiler (`xcrun metal` is absent), and the
  debug build uses `runtime_shaders`, so shader syntax errors surface when a
  renderer is created. The host's `tests/gpu.rs` creates renderers and draws
  every new pipeline.

The renderer does no colour-space conversion. A producer offering anything
other than sRGB must be refused by the contract layer, not drawn here.

## Re-applying on a GPUI Kit upgrade

Copy the new `gpui-pre` and `gpui-pre-apple` from the registry without
`examples/` and `.cargo-ok`, drop `gpui-pre`'s `[[example]]` targets, carry
every `THEOREM PATCH` region (including the cbindgen copy, which must match
`gpui-pre/src/scene.rs` and `window.rs` as described above), and run the
verification above.
