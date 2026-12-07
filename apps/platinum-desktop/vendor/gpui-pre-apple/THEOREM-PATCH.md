# gpui-pre-apple 0.3.15, carried by Platinum Desktop

This is the published `gpui-pre-apple` 0.3.15, the Metal renderer of the exact
GPUI Kit 0.12.0 / gpui-pre 0.3.15 family, applied through `[patch.crates-io]`
in `apps/platinum-desktop/Cargo.toml` (LB-01, PTD-027). It is not offered
upstream. Every change is marked `THEOREM PATCH`.

Why: `gpui::surface()` paints a `CVPixelBuffer` inside GPUI's scene, but this
renderer only draws `420YpCbCr8BiPlanarFullRange`, the format of screen
capture. A browser engine's frames are `IOSurface`s in `32BGRA`. The older
host's 0.3.9 patch (repository root `vendor/gpui-pre-apple/THEOREM-PATCH.md`)
drew them by assuming OpenGL's bottom-up rows and premultiplied alpha. This
port drops those assumptions: the producer states them in each surface's
metadata, and the renderer draws exactly what it was told.

The changes:

- `src/shaders.metal`:
  - `surface_vertex` flips the texture rows only when the surface says
    `SurfaceRowOrder_BottomUp`, and passes the surface's bounds, corner radii
    and alpha mode on.
  - `surface_vertex` samples only the surface's content region (its pixel
    rectangle within the buffer, from the metadata, or the whole buffer),
    using the per-surface texture size; the row order applies within the
    region. A producer may paint a frame into part of a larger buffer.
  - both surface fragments clamp their samples to the content region inset
    by half a texel (`texture_clamp`, from `surface_vertex`): the linear
    filter reads the texels around a sample, and a magnified frame would
    otherwise blend in the stale pixels beyond its edges. For a whole buffer
    the clamp matches the sampler's clamp to edge.
  - `surface_coverage` measures the bounds and radii with `quad_sdf`; both
    surface fragments scale their alpha by it, so a surface is clipped by its
    content mask and its own rounded corners.
  - `surface_bgra_fragment` samples one BGRA plane. `Opaque` forces alpha to
    one, `Premultiplied` divides the colours by alpha (the surface pipeline
    blends straight alpha), and `Straight` is drawn as sampled. YCbCr is
    always opaque, whatever the alpha mode says.
- `src/metal_renderer.rs`:
  - a `surfaces_bgra` pipeline with that fragment and `surface_vertex`;
  - `draw_surfaces` picks the pipeline by pixel format: `32BGRA` is one
    plane, `420YpCbCr8BiPlanarFullRange` is two, and any other format returns
    an error naming it, where upstream asserted. The frame fails rather than
    the process; the contract layer refuses such frames before they reach
    the renderer.
  - `plane_texture` takes the texture size, since a one-plane buffer reports
    no plane sizes;
  - `SurfaceBounds` carries `corner_radii`, `row_order`, `alpha` and
    `content`, filled from the surface;
  - `surface_content` decides a surface's content region in one place: the
    producer's region, or the whole buffer. An empty region, or one outside
    the buffer, fails the frame when it is drawn; it is never clamped;
  - each surface's `release` value is collected with the frame's
    `CVMetalTexture`s and dropped in the command buffer's completion handler,
    so a producer learns its buffer is free only after the GPU's last read.
    Receiving the next frame is not that signal.
  - tests: `render_bgra_surface_rows_in_the_producer_order`,
    `render_ycbcr_surface_rows_in_the_producer_order`,
    `render_ycbcr_surface_clipped_by_its_corners`,
    `render_bgra_surface_alpha_as_the_producer_says`,
    `render_bgra_surface_clipped_by_its_mask_and_corners`,
    `render_bgra_surface_samples_only_its_content`,
    `render_bgra_surface_never_filters_in_pixels_beyond_its_content`,
    `render_ycbcr_surface_never_filters_in_pixels_beyond_its_content`,
    `render_bgra_surface_at_one_and_two_device_pixels_per_pixel`,
    `render_refuses_an_unsupported_surface_format` and
    `surface_release_waits_for_the_gpu_to_finish_the_frame`. Upstream's
    `render_core_video_surface` fills the new `PaintSurface` fields.
- `vendor/gpui/src/scene.rs`: the `SurfaceRowOrder` and `SurfaceAlpha` enums.
  This directory is the snapshot of `gpui` that `build.rs` runs cbindgen over
  to write the shaders' `scene.h`; it is never compiled as Rust. Keep both
  enums identical to the ones in `vendor/gpui-pre/src/scene.rs`, and keep them
  `#[repr(C)]`: cbindgen writes a `repr(u32)` enum as an enum plus a
  `uint32_t` typedef of the same name, which Metal rejects as a redefinition.
- `src/text_system.rs`: `test_layout_line_breaks_ligatures_between_runs` is
  ignored and reads its font at run time. It embedded Zed's
  `assets/fonts/lilex/Lilex-Regular.ttf`, which the published crate does not
  ship, so the crate's tests did not compile at all.

The renderer does no colour-space conversion. A producer offering anything
other than sRGB must be refused by the contract layer, not drawn here.

Re-applying it on a GPUI Kit upgrade: copy the new `gpui-pre-apple` from the
registry without `.cargo-ok`, carry the marked changes (including the snapshot
enums), and run, in `apps/platinum-desktop/`:

```bash
cargo test --locked -p gpui-pre-apple --lib
```
