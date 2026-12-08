# Design Lab and Pattern Language 1.0: verification ledger

One row per acceptance test in `PLAN-AND-ACCEPTANCE.md` (SPEC-THEOREM-DESIGN-LAB-1.0), in the
format that document asks for:

- requirement IDs, test ID and source revision;
- the command;
- the oracle class;
- the measured result or artifact hash;
- the status: `pass`, `fail`, `not run`, `blocked` or `unsupported`;
- limitations and the exact blocker.

Each row stands for what its test actually exercised, and nothing more.

## Revisions

| Key | Repository and branch | Commit |
| --- | --- | --- |
| P | Platinum, `feat/design-lab-1.0` | `b0130bb` |
| T-IR | Theorem, `feat/pattern-language-1.0`: `theorem-design-language`, vendored byte-for-byte into P | `732db3ee30` |
| T-PL | Theorem, `feat/pattern-language-1.0`: Pattern Language service, registry, reconstruction domain | see the Pattern Language section |
| W | Theorem UI, `feat/design-lab-web-consumer` | `c49c0cf8` |

Commands for P run from `apps/platinum-desktop`, on macOS 27 (Darwin 27.0.0), Apple silicon,
Rust 1.100.0. Each one sets `CARGO_TARGET_DIR` to a dedicated target directory.

## Suite totals at these revisions (2026-12-08)

| Suite | Command | Result |
| --- | --- | --- |
| P, mounted UI | `cargo test --locked -p platinum-desktop --test ui` | 56 passed, 0 failed, 1 ignored (`pass4_at_23_smoke_t3_replay_...`, a Pass 4 T3 oracle smoke test that needs `PLATINUM_T3_ORACLE_REPO`; it predates this spec) |
| P, desktop library | `cargo test --locked -p platinum-desktop --lib` | 17 passed |
| P, design store | `cargo test --locked -p platinum-core --test design_store` | 5 passed |
| P, Metal | `PLATINUM_GPU_EVIDENCE=1 cargo test --locked -p platinum-desktop --test gpu` | 17 cases: 16 passed, 0 failed, 1 blocked (`GPU-AT-03-ladybird`) |
| P, production dependencies | `cargo tree --locked -p platinum-desktop --edges normal` | 0 forbidden crates |
| W, web consumer | `bun test src/lib/design-projection.test.ts src/routes/settings/appearance.test.tsx` | 9 passed, 0 failed, 123 assertions |
| T-IR | `cargo test --locked -p theorem-design-language` | see the Pattern Language section |

The Metal evidence (`evidence/gpu/acceptance.json` and the collages) was written from the tree
committed as `b0130bb`. At `1298909`, a second evidence run reproduced all four workbench collages and
every glass and Lab collage byte for byte. Only device and texture identities and the second Lab
particle count (378,475 vs 378,300) changed in the record.

Mutation controls, each run against a copy and then restored:

- **M1:** removed the Lab's re-resolve when the host's options change. Only
  `design_host_backdrop_capability_reaches_the_lab` failed.
- **M2:** removed the host's `backdrop` report. Only `GPU-HOST` failed.
- **M3:** the workbench composer drew no design surface. Only `DL-AT-13-workbench` failed: "the
  composer did not take the candidate's corner (0 pixels)".
- **M4:** the workbench sidebar drew no design surface. Only `DL-AT-13-workbench` failed: "the
  navigation did not take the candidate's material (0 pixels)".
- **M5:** the sidebar drew the navigation role's whole outline, as `1298909` did. Only
  `DL-AT-13-workbench` failed: "the docked sidebar draws an edge against its neighbors" (leading
  and top device pixels 59, 56, 54 on a 29, 27, 25 ground).
- **M6:** the specimen stage and the mode panel stacked in one column, as before `2220bc3`. Only
  `design_lab_mode_panel_is_in_view_when_its_mode_is_chosen` failed: "the panel is not beside the
  stage", with the Make panel at y = 941 in a 900-tall window.

An earlier form of `DL-AT-13-workbench` compared the built-in theme with a candidate. It passed
under M3, because the candidate's palette changed the composer's colors whatever the surface did.
The case now compares candidates from one recipe that differ in a single slot. A second defect
showed up in the evidence run: previewing writes the controller's appearance into the kit's
global theme, and the glass cases that run later had been drawing with the workbench's font size.
The case now restores that theme, and the glass collages are byte-identical to their committed
versions again.

Viewing the navigation collage for the design review found a third defect in `1298909` itself: the
sidebar drew the navigation role's whole outline, so under a design a 1 px separator ran along the
window's leading edge and under the title bar. The sidebar meets the frame on three sides, so the
only part of the outline that can show is its trailing edge. It now takes the role's material as
its background and the role's edge color on its existing trailing border. The case checks the
leading and top device pixels against the ground, with the trailing edge as the positive control
(M5).

Screenshots of the Lab at 1440 x 900 found a fourth defect: the Make, Graph and Understand panels
started below the specimen stage. Choosing Graph changed 126 of 5.2 million pixels, which was only
the tab's highlight, so a mode's tab did not show that mode until the column was scrolled. This
fails the gpui-kit design review's interaction promise. In `2220bc3` the stage and the panel share
one wrapping row. The panel sits beside the stage whenever the column has room for
`MODE_PANEL_MIN` (288 pt), and wraps below it in a narrower window. The mounted-native case
`design_lab_mode_panel_is_in_view_when_its_mode_is_chosen` checks both layouts. At 1440 x 900, with
the library and inspector open, each panel must start beside the stage and in the top third of the
window. At 1024 x 700 the panel must wrap below the stage and stay inside the window's width. M6 is
its control. With this case, the mounted UI suite at `2220bc3` is 57 passed, 0 failed, 1 ignored,
and the desktop library is 17 passed. A Metal evidence run at `2220bc3` gave the same 16 passed
and 1 blocked, with every collage byte-identical to its committed version. Only timings, device
and texture identities, and the second Lab particle count (378,579) differed, so the committed
`acceptance.json` from `b0130bb` stands. The regenerated screenshots are under
`/Volumes/SSD Samsung/lanes/design-lab-1.0/screenshots/2220bc3/`. They are outside the repository
and are not evidence for any row.

## Oracle classes

- **unit/property:** in-process functions and proptest sweeps.
- **filesystem:** real files written and reread, with failure injection.
- **mounted native:** the real `WorkbenchView` in a headless GPUI window on GPUI's test platform.
  Routes, keys, pointer, element state and painted text are real. Pixels are not drawn.
- **native GPU:** offscreen windows drawn by the real vendored Metal renderer. Frames are read back
  with `capture_screenshot`, which is the only readback and is counted. Renderer and pass counters
  are read directly.
- **real web:** the Theorem UI consumer in its own bun test runner (happy-dom). It checks
  attributes and computed values, not pixels.
- **live registry/owner:** a real registry, session and owner in a running service.

String goldens and drift-locks are never used to discharge a visual claim.

## Design Lab (DL)

| Test | Req | Rev | Command | Oracle | Result / artifact | Status | Limitations |
| --- | --- | --- | --- | --- | --- | --- | --- |
| DL-AT-01 | DL-001 | P | `cargo test --locked -p platinum-core --test design_store dl_at_01` | filesystem | Legacy v2 config migrates, saves and reopens with exact colors, pins, density, font and preserved unknown payload. One effective owner. | pass | Fixture config, not a user's real profile. |
| DL-AT-02 | DL-002, PL-005 | T-IR | `cargo test --locked -p theorem-design-language` in Theorem `rustyredcore_THG` | unit/property | Serialization round trip, order-independent normalization, seed replay, and refusal of non-finite and out-of-range values (`tests/properties.rs`). | pass | Runs in Theorem. The vendored copy is byte-identical (`scripts/check-design-language-vendor.sh`), but it is not a workspace member in P, so it is not rerun there. |
| DL-AT-03 | DL-003 | T-IR, P | as DL-AT-02; `cargo test --locked -p platinum-desktop --test ui dl_at_07` | unit/property, mounted native | A pin survives an accent change and unpinning restores derivation. Unpinned consumers follow the accent in the mounted Lab. | pass | Conflicting-pattern diagnostics are covered only by the IR's refusal tests. No mounted test drives a conflicting pattern. |
| DL-AT-04 | DL-004 | T-IR | as DL-AT-02 | unit/property | Outline properties at zero, tiny and large bounds, aspect extremes, corner ranges, insets and scales: closed, finite and continuous. | pass | Reference-offset tolerance is checked against the IR's own construction, not an external drawing. |
| DL-AT-05 | DL-004, GPU-002 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_05` | mounted native | Pointer targets follow the painted continuous corner at 1x and 2x. Handles are intentionally enlarged. | pass | Mask, fill and stroke pixel alignment is not read back here. |
| DL-AT-06 | DL-005 | T-IR | as DL-AT-02 | unit/property | Palette sweep: colors stay in gamut, role pairs stay readable, light and dark are independent, and impossible pins get explicit diagnostics. The web projection meets its contrast gate on emitted 8-bit colors (144-case sweep). | pass | none |
| DL-AT-07 | DL-005, DL-009 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_07` | mounted native | An accent edit updates the home, folder, send, profile, selection and harmonic icon layers. Warning, error and success keep non-color cues. | pass | Icon layers are checked as resolved values on mounted elements, not as pixels. |
| DL-AT-08 | DL-006 | T-IR | as DL-AT-02 | unit/property | Elevation is independent of shape and material, and nested flat content gets no accidental elevation. | pass | Shadow profiles are compared as resolved values. No rendered shadow is diffed. |
| DL-AT-09 | DL-007 | P, T-IR | `cargo test --locked -p platinum-desktop --test ui dl_at_09`; IR spring property | mounted native, unit/property | Rapid drag, reverse and release keep the grip within 0.01 pt. An interrupt holds position. No size change. Reduced motion lands without animating, and keys still work. | pass | Continuity is measured on the model position per frame, not on captured video. |
| DL-AT-10 | DL-007, DL-011 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_10_15` | mounted native | During repeated previews, focus stays in the composer, the send button's bounds and the composer anchor are unchanged, and typing lands in the same draft. | pass | The test does not inject late asynchronous previews from a remote source. Previews are staged locally. |
| DL-AT-11 | DL-008 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_11` | mounted native | The Lab opens through the command palette, Settings, the key and the menu. Real specimens respond to pointer and keyboard in light, dark, narrow and wide. | pass | none |
| DL-AT-12 | DL-008, DL-009 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_12` | mounted native | The corner handle, the inspector and the graph editor edit one parameter, with the same preview from each. Undo and redo round-trip. | pass | none |
| DL-AT-13 | DL-010, PL-008 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_13`; `cargo test --locked -p platinum-core --test design_store dl_at_13`; Metal case `DL-AT-13-workbench` | mounted native, filesystem, native GPU | A staged candidate leaves the workbench alone until previewed: under specimen scope the composer and navigation surfaces are absent. After a workbench preview, the composer's radius is the candidate's. Cancel returns the exact committed revision. A restart does not activate a draft.<br>Metal (1280 x 800, a real thread on a loopback Theorem, composer at 248, 656, 1032 x 144 pt): a composer corner of 14 vs 28 changes 7,152 pixels, 0 of them outside the composer; a navigation material of `canvas` vs `selection` changes 717,448 pixels, 0 of them outside the sidebar; the sidebar shows the design's edge only on its trailing side (leading and top device pixels equal the ground); the composer does not move; after Cancel, 0 pixels differ from the committed frame (max channel difference 0). Collages `evidence/collages/workbench/*.png` (hashes in `FIDELITY-SEAL.md`). | pass | Offscreen windows. Only the composer and navigation roles draw a design surface in the workbench. The other roles take the palette through the kit theme (see Known gaps). |
| DL-AT-14 | DL-010 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_14`; `... --test design_store dl_at_14` | mounted native, filesystem | Compile failure, failed durable write, stale base and an invalid import each keep last-good, write no receipt, and leave recovery reachable. | pass | none |
| DL-AT-15 | DL-011 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_10_15` | mounted native | Across preview, activation and restore: same conversation, no duplicate thread, same terminal ID, PTY process alive, draft and focus kept. | pass | Partial against the row. There is no active run ID, because there is no live model run in the fixture, and no Ladybird page or lease (blocked: the Ladybird branch is absent on this head). |
| DL-AT-16 | DL-012 | P, W | `cargo test --locked -p platinum-desktop --test ui dl_at_16`; `... --test design_store dl_at_16`; in W: `bun test src/lib/design-projection.test.ts src/routes/settings/appearance.test.tsx` | mounted native, filesystem, real web | The bundle round-trips pins, patterns and opaque fields without executing them. The web export equals the projector's output. W applies it through its Settings route with an explicit unsupported-effect report. Fixture sha256 `e9a843fdbd630dde3b8c62bae1a34bdd68d9ee468f9d3f6140d2552edf6ae86d`. | pass | happy-dom proves attributes, not pixels. Refraction parity is reported unsupported, never claimed. |

## GPU

Native GPU rows come from one run of
`PLATINUM_GPU_EVIDENCE=1 cargo test --locked -p platinum-desktop --test gpu`. Its measured record is
`evidence/gpu/acceptance.json`. Sources, licenses and reference hashes are in
`evidence/LEDGER.md`.

| Test | Req | Rev | Case | Oracle | Result / artifact | Status | Limitations |
| --- | --- | --- | --- | --- | --- | --- | --- |
| GPU-AT-01 | GPU-001, GPU-002 | P | `GPU-AT-01` | native GPU | The custom surface is drawn on GPUI's own device and queue, oriented correctly, with no CPU readback beyond the counted capture. | pass | Offscreen. The on-screen present path is GPU-AT-08 live. |
| GPU-AT-02 | GPU-002, GPU-003 | P | `GPU-AT-02a`, `02b`, `02c`, `02-lab` | native GPU, mounted native | Story: particles animate beside working controls; bounds, clipping, edges and z-order hold; resize and scale changes work.<br>Native Lab (`02-lab`, 1280 x 800 window, stage at 248, 255.5, 480 x 240 pt): frames 400 ms apart differ in 406,765 and 378,475 pixels; 3 command buffers in 3 frames; 0 differing pixels and 0 command buffers while paused, still composited; the static skin re-encodes 0 in 4 frames with 220 distinct colors, and its button works; 0 custom work before the mode opens and after it is left.<br>Mounted (`gpu_003_...`): every control is driven, and at the 880 x 560 minimum window the stage and controls stay inside the window. The controls wrap below the stage, scroll into view, and still pause the field.<br>Collages `evidence/collages/lab/gpu-particles.png`, `lab/gpu-skin.png` (hashes in `FIDELITY-SEAL.md`). | pass | Sequence frames, not video. The on-screen window is not exercised (see GPU-AT-08). |
| GPU-AT-03 | GPU-002, GPU-007 | P | `GPU-AT-03`, `GPU-AT-03-ladybird` | native GPU | Two windows, then close and reopen: no wrong-context textures, no stale frames, no premature release. | blocked | The external Ladybird frame-lease regression is blocked: the Pass 5 Ladybird branch is absent on this head. |
| GPU-AT-04 | GPU-004 | P | `GPU-AT-04a`, `04b`, `04c` | unit/property, native GPU | The CPU Sdf2d translation matches independent analytic distances. The GPU material matches the committed CPU references within 3 per 8-bit channel. A live recipe edit replaces only the program buffer, with no rebuild. | pass | Translated from Makepad `15cf31c` (MIT). Arbitrary Makepad DSL is unsupported. |
| GPU-AT-05 | GPU-005 | P | `GPU-AT-05` | native GPU | A moving grid behind glass bends only inside the material. Only the earlier scene prefix is sampled, with no self-feedback or overlay sampling, and text stays as sharp as on the opaque fallback. | pass | Offscreen compositor capture. |
| GPU-AT-06 | GPU-006 | P | `GPU-AT-06`, `GPU-HOST`; ui `design_host_backdrop_capability_reaches_the_lab` | native GPU, mounted native | Reduced transparency, an unsupported renderer and a device error each activate a named fallback that keeps focus, input, status and contrast.<br>`gpu::design_host()` reports `backdrop` only while glass can sample. The appearance owner and the Lab re-resolve when it changes (mutation-checked). | pass | Contrast is tested on the committed worst-case backdrops. |
| GPU-AT-07 | GPU-007 | P | `GPU-AT-07` | unit/property, native GPU | Oversized textures, excess particles, graph depth and iterations, unauthorized samples and code imports are refused before work. Stale results never install. Allocation is bounded and idle encodes nothing. | pass | none |
| GPU-AT-08 | GPU-008 | P | `GPU-AT-08-offscreen`; `cargo run --locked -p platinum-desktop --example design_lab_profile` | native GPU | Offscreen: per-state p50, p95 and p99 for CPU, encode, UI and GPU. No custom-pass or backdrop work in the disabled and native-only states, and real work in the other three. | pass (offscreen); blocked (live) | The live on-screen profile, with present intervals and dropped frames, is blocked: the session was locked and the display asleep (`evidence/gpu/profile.md`). Thresholds are not owner-approved. |
| GPU-AT-09 | GPU-001, GPU-008 | P | `cargo tree --locked -p platinum-desktop --edges normal`, the guard pattern from `scripts/bundle-macos.sh` | filesystem | 1297-line production tree, with 0 matches for servo, gstreamer, ladybird, t3-server, gpui-fast, theoremweb, platinum-t3-bridge or axum. | blocked | The dependency half passes. Ladybird feature and frame-lease tests are blocked: the branch is absent. No legacy GPUI 0.3.9 regression run exists on this head. The bundle script was not run (it signs). |

## Pattern Language (PL)

Not recorded yet. The Pattern Language lane (T-PL) is still running, so PL-AT-01 through PL-AT-09
are **not run** at this revision of the ledger.

## Integrated witness (PL-AT-10)

**Not run.** It needs the Pattern Language service from T-PL.

## Known gaps carried forward

- In the workbench, only the composer and the navigation sidebar draw their role's surface. The
  composer draws its shape, material, outline and elevation. The sidebar draws its material, edge
  color and elevation; its shape cannot show, because it meets the frame on three sides. The other roles (workspace ground, toolbar, row, status, input, content,
  popover, artifact, presence and the terminal and browser hosts) take the design's palette through
  the kit theme. The Lab draws their material, geometry and elevation on its specimens.
- The Lab's own chrome follows the revision's palette through the kit theme. It has no composer-like
  surface of its own.
- The kit's `Button::selected` is not exposed through accessibility semantics or the test observer,
  so segmented choices in the Lab announce their label but not their selection. AccessKit is not
  exercised headless.
- Theorem UI's Settings lists `surface-raised` but its schema rejects it. This predates this work.
  The projector no longer emits it.
- There is no terminal-UI or Rune consumer. `docs/plans/design-lab/projections.md` records their
  contracts only.
- Thinking Sand is unpublished. GPU-001 is an independent implementation of the proposal's shape.
- In the Lab's GPU mode, the glass specimen lies over an almost uniform dark shader skin, so its
  refraction barely shows in a screenshot. The glass collages measure the pass. A person checking
  the specimen by eye needs a backdrop with more contrast, which the Lab does not offer yet.
- `tests/gpu.rs`, `src/gpu/*.rs` and `stories.rs` carry formatting drift from their first commits.
  This change formats only the files whose drift was its own.
