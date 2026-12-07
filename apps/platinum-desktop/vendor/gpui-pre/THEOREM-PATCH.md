# gpui-pre 0.3.15, carried by Platinum Desktop

This is the published `gpui-pre` 0.3.15 with a `surface()` element that
carries its producer's metadata, its corner radii and a release value to the
renderer, applied through `[patch.crates-io]` in
`apps/platinum-desktop/Cargo.toml` (LB-01, PTD-027). Every change is marked
`THEOREM PATCH`. The crate's `examples/` are left out, and with them the
`[[example]]` targets in `Cargo.toml` (`autoexamples = false` was already set).

Why: an externally rendered view is a `surface()` in a rounded card. Upstream's
`Surface::paint` ignored its style's corner radii (its own `TODO`), said
nothing about the buffer's row order or alpha, and gave the producer no way to
learn when the GPU had finished with a buffer.

The changes:

- `src/scene.rs`:
  - `PaintSurface::corner_radii`, `PaintSurface::metadata` and
    `PaintSurface::release`;
  - `SurfaceRowOrder` (`TopDown`, `BottomUp`) and `SurfaceAlpha` (`Opaque`,
    `Premultiplied`, `Straight`), both `#[repr(C)]`, and the content region
    (`Option<Bounds<DevicePixels>>`, the frame's rectangle within its buffer
    in memory coordinates; `None` is the whole buffer), in
    `SurfaceMetadata`. Nothing is inferred from the buffer: the default is
    the whole buffer, top-down and opaque.
  - `SurfaceRelease`, an `Arc<dyn Any + Send + Sync>` the scene holds and the
    renderer holds until the command buffer that read the buffer completes.
    Dropping the last clone is the producer's release signal.
- `src/window.rs`: `Window::paint_surface` takes the corner radii (clamped to
  the bounds and scaled, as `paint_quad` does), the metadata and the release.
- `src/elements/surface.rs`: `Surface::metadata` and `Surface::release`
  builders; `paint` passes its style's corner radii and both values on.

The renderer draws them with `vendor/gpui-pre-apple`'s matching patch, whose
cbindgen snapshot must carry identical copies of the two enums.

Re-applying it on a GPUI Kit upgrade: copy the new `gpui-pre` from the
registry without `examples/` and `.cargo-ok`, drop its `[[example]]` targets,
carry the marked changes, and run, in `apps/platinum-desktop/`:

```bash
cargo test --locked -p gpui-pre-apple --lib metal_renderer
```
