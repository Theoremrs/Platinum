# Design Lab evidence ledger

Every outside source the Design Lab lanes translate, port or measure against,
with the pinned revision, its author and license, and the sha256 of each
reference artifact committed from it. References are committed before any
GPU output is compared against them.

## Sources

| Lane | Source (URL, pinned commit) | Author, license | Used as | Source sha256 |
| --- | --- | --- | --- | --- |
| GPU-004 SDF material | <https://github.com/makepad/makepad>, `draw/src/shader/sdf.rs` at `15cf31c3a0f67f762acf7c382b8322554b6415d3` | Copyright (c) 2023 Makepad B.V., MIT | Translated from: `viewport_px`, `calc_blur`, `fill_keep_premul`/`fill`, `stroke`, `glow`, `union`, `intersect`, `subtract`, `gloop`, `blend`, `circle`, `box`, `box_all`, `rect`, `clear` (Rust CPU reference in `crates/platinum-desktop/src/gpu/sdf.rs`, Metal kernel in `src/gpu/shaders/sdf.metal`). Arbitrary Makepad DSL is not supported. | `6942529cf3f5d198ee9a681e8a6ca75dcab0dbabdb94514257f95eba67e9a183` |
| GPU-004 SDF shadow | `GaussShadow::rounded_box_shadow` in the same Makepad file, which says it is "ported from <https://madebyevan.com/shaders/fast-rounded-rectangle-shadows/>" | Evan Wallace, CC0 (as stated in the Makepad source) | Translated from the Makepad port, not from the original page | (same file as above) |
| GPU-001 custom pass contract | Thinking Sand proposal, <https://github.com/zed-industries/zed/discussions/66371> | Proposal author; no code taken | Shape of the per-backend pass hook only. Independent implementation; no code from the proposal or its engine. Grains are not integrated. See `vendor/PATCHES.md`. | not applicable |

## Reference artifacts

CPU references rendered by `platinum_desktop::gpu::sdf::render` (f32, pixel
centers at `(x + 0.5) / scale`) at backing scale 2.0 for the 320 x 200 pt
specimen, composited over the light theme background (RGB 255, 255, 255) with
`out = quantize(src / 255 + bg / 255 * (1 - a / 255))`, src premultiplied.
Produced by:

```sh
cd apps/platinum-desktop
PLATINUM_GPU_WRITE_REFS=1 env -u CARGO_TARGET_DIR cargo test --locked -p platinum-desktop --test gpu
```

The GPU-AT-04 comparison tolerance, declared here before any GPU comparison
ran: each 8-bit channel within 3 of the reference (`SDF_TOLERANCE` in
`crates/platinum-desktop/tests/gpu.rs`).

| Artifact | Parameter set | Size (px) | sha256 |
| --- | --- | --- | --- |
| `evidence/refs/sdf-shapes@15cf31c.png` | shapes | 640 x 400 | `e3afd1fa9eefa552faafd0262db7048aca41463c3c18a0e2d241d7717d4b01cb` |
| `evidence/refs/sdf-gloop@15cf31c.png` | gloop | 640 x 400 | `640bb9d3fd51f6772ada376e09c816502c2ae14cb833d4773e033e70f553400e` |
| `evidence/refs/sdf-shadow@15cf31c.png` | shadow | 640 x 400 | `9210d17fc8090e2c5e739b22fca704e4c12ef18c0563cb016e8adfb2972d804a` |
| `evidence/refs/sdf-pattern@15cf31c.png` | pattern | 640 x 400 | `ca0851739ae2e83a805ecd63cde7930b0ac0dba153b50602d4b3fb695140835b` |

`evidence/refs/sdf-refs.json` records the same set with its render settings.

Independent of the Makepad translation, GPU-AT-04 also checks
`sdf::shade` against closed-form f64 distances for circles and rounded
rectangles written from the geometry, not from the Makepad source.

## Frame profiles (GPU-008, GPU-AT-08)

Both drivers measure the same frozen workload,
`platinum_desktop::gpu::profile::ProfileWorkload`, in five states: disabled,
native-only, custom-material, glass and particles.

| Artifact | Driver | What it can show |
| --- | --- | --- |
| `evidence/gpu/acceptance.json`, case `GPU-AT-08-offscreen` | `cargo test --locked -p platinum-desktop --test gpu` | Offscreen frame cost per state (frame CPU, encode CPU, UI CPU, GPU and custom-pass GPU p50/p95/p99), renderer counters, readbacks and resident bytes, on a clock stepped 1/120 s per frame. It asserts no custom-pass or backdrop work in disabled and native-only, and real work in the other three. No display is involved, so there are no present intervals, refresh or dropped-frame statistics. |
| `evidence/gpu/profile.json`, `evidence/gpu/profile.md` | `cargo run --locked -p platinum-desktop --example design_lab_profile` | A real on-screen window on the wall clock: present intervals, dropped frames and the spec's starting gate (p95 within the refresh interval; not owner-approved), cold and warm, two rounds. The committed record is `blocked`: the session was locked and the display asleep, so no window was opened. Rerun it with the display awake and unlocked; the window takes focus for about 80 s. |
