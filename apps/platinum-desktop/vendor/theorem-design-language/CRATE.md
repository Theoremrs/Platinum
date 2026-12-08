# theorem-design-language implementation record

Source inspected: branch `feat/pattern-language-1.0`, based on `ce442e7081`,
with this crate as a new uncommitted directory at review time (2026-12-08).
Governing spec: SPEC-THEOREM-DESIGN-LAB-1.0 and its TECHNICAL-REQUIREMENTS
(DL-002..009, PL-002..006).

## Purpose and boundary

The crate owns the Design IR: the recipe value, its operator graph, the
resolution rules, the executable pattern language, portable bundles, the CPU
reference raster, inverse inference and the web and terminal projections. It
is a pure library in the `rustyredcore_THG` workspace (`Cargo.toml` member
`crates/theorem-design-language`). It performs no I/O apart from encoding and
decoding byte buffers (PNG, canonical JSON), reads no clock and uses no
randomness the recipe does not seed.

It does not own durable storage, activation, permission, the GPU renderer or
any product surface. Callers hold those:

- Platinum holds the appearance library, revisions, last-good and activation
  receipts, and paints with GPUI and its custom pass. It vendors this crate.
- The Theorem `pattern_language` service holds evidence intake, persistence,
  lineage and publication. It calls `infer`, `pattern`, `bundle` and
  `project`.
- Theorem UI holds the web appearance owner (`src/lib/appearance.ts`); this
  crate only produces a value shaped for its overrides schema.

## Flow

1. `Recipe` (`src/recipe.rs`) holds a `graph::Graph` of typed operator nodes,
   a palette node, role bindings (`Role` x `Slot` -> node), scoped colour pins,
   applied pattern records, required capabilities and an opaque `unsupported`
   map. `Recipe::apply(Edit)` is the only mutation; it normalizes and
   validates against `Limits`.
2. `Recipe::resolve(ResolveOptions, Limits)` evaluates the graph per role.
   A role without a binding inherits from its parent role (`Role::parent`),
   except elevation, which never inherits. Glass without the `backdrop`
   capability falls back to frost, and reduced transparency forces pigment;
   both record a `SlotOrigin::Fallback` reason. Role-scoped pins produce a
   separate palette for that role.
3. Palettes (`src/palette.rs`, `src/color.rs`) are solved in OKLCH, gamut
   mapped, and checked for WCAG contrast on the stored 8-bit colour, so a
   passing pair stays passing after hex serialization. A pinned colour that
   fails its pair is reported with a suggestion and left as pinned.
4. Patterns (`src/pattern.rs`) are ordered steps that become validated
   `Edit`s. `unfold` keeps every intermediate stage, so a pattern
   application can be inspected and reversed. Two patterns that set the same
   target produce a `Conflict` diagnostic; there is no silent last-writer
   resolution.
5. Bundles (`src/bundle.rs`) are canonical JSON with a `dl1-sha256` content
   id. Import checks size, schema, hash and limits, preserves unknown
   operators, bindings and fields as opaque entries, and re-merges them on
   export so a round trip is byte-exact. `Revision` is an immutable named
   snapshot whose id covers its name, parent and recipe.
6. `raster::render` paints a `Scene` from a `ResolvedDesign` on the CPU. It
   is the numerical reference for the GPU pass and the synthesis step of
   inference, not a product renderer.
7. `infer::infer` measures an image (ground, fill, edges by subpixel
   coverage, an elevation profile), fits elevation, then fits corners by
   synthesis against the reference raster across the rect, rounded,
   continuous and superellipse families. Candidates within the ambiguity
   margin are retained; parameters the evidence cannot determine are
   reported with the next evidence that would determine them.
8. `material_infer::infer_material` takes a primary frame over a uniform
   backdrop, optional registered frames (same size and surface) and
   authorized `DeclaredMaterial` source facts. From the primary frame alone
   it keeps pigment, frost and glass whenever each reproduces the interior
   fill: frost and glass carry the feasible opacity interval (the in-gamut
   tints) as `Origin::Unidentifiable`, and the result names the
   distinguishing observation. A frame whose backdrop the capturer declared
   is fitted by forward rendering every hypothesis with the reference raster
   (frost opacity grid; glass opacity x blur {1,2,4,8,14,24} x refraction
   {0,4,8}) and the ambiguity rule removes the rest, each rejection recording
   the frame id and the residuals. A frame with an unknown backdrop is read
   statistically (mean and detail transmission of linear luminance, interior
   against the ring outside the surface) under a stationary-backdrop
   assumption. A source fact filters to its kind with
   `Origin::SourceVerified`; a fact the pixels rule out is returned in
   `conflicts` and not applied. `apply_material` binds a hypothesis to a role
   as a role-scoped `Elevated` tint pin plus an `inferred.material` node.
9. `project::web` maps a resolved design onto Theorem UI's custom palette
   tokens (exactly the tokens that palette accepts; `surface-raised` is
   derived from `popover` there) and materials map. It re-solves ink tokens
   against every pair of that consumer's contrast gate, judged on the
   emitted 8-bit colours as the web judges them; accent hover and pressed
   step away from the on-accent ink. It lists shape, elevation, spring
   motion and role-scoped pins as unsupported. `project::tui` gives truecolor, nearest
   xterm-256, attributes and status cues.

## Errors and limits

Every fallible entry point returns `DesignResult<T>` with a typed
`DesignError` (`src/error.rs`): invalid colour or parameter, unknown
operator, type or unit mismatch, non-finite value, missing node, cycle,
limit, expression, role binding, schema, hash mismatch, missing capability,
pattern step and parse errors. `Limits` (`src/limits.rs`) bounds nodes,
parameters per node, expression depth and terms, text length, patterns,
steps, bundle bytes, opaque entries, particles and iterations; images are
bounded separately by `raster::MAX_PIXELS`. Values are immutable; there is no shared state or
concurrency inside the crate.

## Attribution

Continuous corners are translated (not copied) from figma-squircle
`src/draw.ts` at `45622dc2e9b23d69a44be673d15d1152c50df8d8`, MIT, Copyright
(c) 2021 Tien Pham. The rounded-box SDF and smooth union follow Makepad's
formulations (MIT) at `15cf31c3a0f67f762acf7c382b8322554b6415d3`.

## Evidence

All runs: `rustyredcore_THG`, `--offline`, host aarch64-apple-darwin, dev
profile, pooled slot-1, on the dirty tree described above.

| Property | Evidence kind | Command | Result |
| --- | --- | --- | --- |
| Unit behaviour of every module | unit tests | `cargo test -p theorem-design-language --lib` | 59 passed |
| DL-012: the web projection is a palette Theorem UI accepts: only its 36 tokens and every pair of its `COLOR_PAIRS` gate (main 90b21a3b) met on the emitted hex, for Calm and Calm with a glass composer across 72 accents; a positive control sees a planted failure | unit sweep, plus three mutation checks (unrounded solver, fixed state direction, `surface-raised` restored: each fails it) | `cargo test -p theorem-design-language --lib project` | 5 passed |
| Recipe round trip, identity, seed as string, exact bundle bytes, seeded replay, refusal of malformed, oversized, deep, unit-mismatched and cyclic input, outline and field agreement, palette gamut and contrast sweep, pin independence, elevation independence, spring continuity, hit targets | property tests (proptest) and fixtures | `cargo test -p theorem-design-language --test properties` | 13 passed |
| Known recipe recovered within 1.0 px radius and 0.01 colour tolerance; held-out viewport at 2x under 1% differing pixels; ambiguous corner keeps two or more candidates; forward generation byte-stable | synthesis round trip | `cargo test -p theorem-design-language --test inference` | 4 passed |
| PL-AT-05: one uniform frame keeps pigment and frost (and glass) with interior residual under 1.0; a declared grid frame narrows to frost with opacity 0.70 inside an interval no wider than 0.10, pigment and glass rejected by that frame id, and the re-rendered program differs from the frame on under 1% of pixels at threshold 6; the statistical path narrows to frost within 0.20; a glass truth is not taken for frost; a source fact narrows with `SourceVerified` and a contradicted fact is a reported conflict; deterministic; unregistered frames refused | synthesis round trip with frozen tolerances, plus a mutation check (forward narrowing disabled: 3 of 7 fail) | `cargo test -p theorem-design-language --test material` | 7 passed |
| Lints | clippy | `cargo clippy -p theorem-design-language --tests` | no findings in this crate |
| GPU agreement with the CPU raster | not run here | owned by the Platinum GPU lane | not assessed |
| Inference on real screenshots | not run | needs owner-supplied evidence | not assessed |

## Known limitations

- The tolerances in the inference tests are proposed, not owner approved.
- Inference fits one role's surface at a time and the two top corners; it
  does not segment whole screens.
- Material inference assumes registered frames and, without a declared
  backdrop, a stationary backdrop under the surface; partial backdrop periods
  bias the statistical estimate, which is why its interval is wider. Glass
  with blur below 1px and no refraction is optically frost and is reported
  as equivalent, not separated.
- The raster shadow and glass are reference approximations (offset-SDF
  smoothstep shadow, 25-tap box blur glass), chosen to be cheap and exact to
  reproduce, not to match any platform material.
- `project::web` covers only what Theorem UI's appearance owner can express;
  everything else is reported, not approximated silently.
