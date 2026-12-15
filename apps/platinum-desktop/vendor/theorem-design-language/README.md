# theorem-design-language

Renderer-neutral Design IR for Theorem's Design Lab and Pattern Language
(SPEC-THEOREM-DESIGN-LAB-1.0). A design is a typed, versioned **recipe**: a
graph of shape, material, elevation, lighting, motion and palette operators
bound to stable presentation roles (workspace ground, navigation, composer,
toolbar, row, status, input, content, popover, terminal host, browser host,
artifact, presence). Resolving a recipe gives every role a shape, material,
elevation, motion and perceptual palette, each with its recorded origin.

The crate is pure Rust with no I/O beyond byte buffers, no clock and no
unseeded randomness. Platinum (native GPUI), the Theorem `pattern_language`
service and the Theorem UI web projection all consume the same values.

## What it holds

| Module | Responsibility |
| --- | --- |
| `recipe` | `Recipe`, `Role`, `Slot`, `Edit`, resolution with inheritance, fallbacks and origins, inspection and dependents. |
| `graph`, `expr` | Operator registry v1, typed parameters with units, bounded expressions, cycle and limit checks. |
| `geometry` | Rect, rounded, continuous (squircle) and superellipse outlines; one signed-distance field for fill, stroke, clip and hit testing. |
| `color`, `palette` | OKLab/OKLCH, gamut mapping, WCAG contrast judged on the stored 8-bit colour, 24 solved palette roles with pins. |
| `material`, `motion` | Pigment, paper, gradient, frost and glass materials; spring motion with reduced-motion handling. |
| `pattern` | Executable, composable patterns, reversible unfolding, conflict diagnostics and the starter pattern language. |
| `bundle` | Canonical JSON bundles with `dl1-sha256` content ids, immutable named revisions, opaque preservation of unknown operators and fields. |
| `raster` | CPU reference renderer, PNG in and out, pixel diff, heatmap and collage. It is the numerical oracle for GPU and inference work. |
| `infer` | Evidence to candidate recipes by measurement and analysis by synthesis, with retained alternatives and unidentifiable parameters. |
| `material_infer` | Material hypotheses (pigment, frost, glass, paper, gradient) retained when one frame cannot separate them, narrowed by registered frames or authorized source facts with provenance. |
| `project` | Web projection into Theorem UI's appearance overrides and a terminal (truecolor and xterm-256) projection, each with an explicit unsupported list. |

## Use

```rust
use theorem_design_language::{Limits, Recipe, ResolveOptions, Role};

let limits = Limits::default();
let recipe = Recipe::calm();
let design = recipe.resolve(&ResolveOptions::default(), &limits)?;
let composer = &design.roles[&Role::Composer];
# Ok::<(), theorem_design_language::DesignError>(())
```

## Build and test

From `rustyredcore_THG`, in the checkout's pooled cargo slot:

```sh
cargo test -p theorem-design-language --lib
cargo test -p theorem-design-language --test properties
cargo test -p theorem-design-language --test inference
cargo test -p theorem-design-language --test material
```

## Attribution

- Continuous corners are translated from
  [figma-squircle](https://github.com/phamfoo/figma-squircle) (MIT,
  Copyright (c) 2021 Tien Pham), pinned at
  `45622dc2e9b23d69a44be673d15d1152c50df8d8`, which implements Figma's
  [Desperately seeking squircles](https://www.figma.com/blog/desperately-seeking-squircles/).
- The rounded-box SDF and the smooth union follow the formulations used by
  [Makepad](https://github.com/makepad/makepad) (MIT) at
  `15cf31c3a0f67f762acf7c382b8322554b6415d3`. These are translations;
  no upstream source is copied.

See [CRATE.md](CRATE.md) for the implementation record.
