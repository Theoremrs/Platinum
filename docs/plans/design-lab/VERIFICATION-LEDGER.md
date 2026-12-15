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
| P-PL | Platinum, `feat/design-lab-1.0`: the Lab's Pattern Language client and material inference | `7ea9c9f` |
| P-GLASS | Platinum, `feat/design-lab-1.0`: the role renderer (closeout P0): outline-clipped backdrop (`a298c77`), role glass in the Lab and workbench composers (`37634f7`), its Metal cases and evidence | `f87029c` |
| P-COMPOSE | Platinum, `feat/design-lab-1.0`: a result applied to its role (closeout step 6), the commit that adds this key | see `git log --grep "apply a capture to its role"` |
| P-SHARED | Platinum, `feat/design-lab-1.0`: a shared scope's authorized design, desired against effective (closeout step 3). The store half is `0f2e352`; the Lab half is the commit that adds this key. | see `git log --grep "shared design"` |
| P-CROP | Platinum, `feat/design-lab-1.0`: a capture cropped to its selection before it is sent, with size checks before decoding (closeout step 6), the commit that adds this key | see `git log --grep "crop a capture to its selection"` |
| P-DEST | Platinum, `feat/design-lab-1.0`: the Lab names where its work goes and drops an answer from a destination it no longer uses (closeout step 6), the commit that adds this key | see `git log --grep "name where the Lab's work goes"` |
| P-SPILL | Platinum, `feat/design-lab-1.0`: a Pattern Language answer stored behind a `tool_result_fetch` handle is read back in pages and checked (closeout step 6), the commit that adds this key | see `git log --grep "read back a Pattern Language answer"` |
| P-SCHEMA | Platinum, `feat/design-lab-1.0`: the client checks the native envelope's schema, and the local stand-in writes the real one (closeout step 6), the commit that adds this key | see `git log --grep "check the native envelope schema"` |
| P-ALT | Platinum, `feat/design-lab-1.0`: every result card draws its role now, after Apply and after Replace (closeout step 6, visual alternatives), the commit that adds this key | see `git log --grep "draw each result's role"` |
| T-PL | Theorem, `feat/pattern-language-1.0`: Pattern Language service, registry, reconstruction domain, native door (`6a048f485a`). The branch head `6f3539ea36` adds documentation only. | `50ef07de97` |
| T-HOST | Theorem, `feat/pattern-language-1.0`: each activation bound to an exact agency approval (`b7be358382`, closeout step 2) and the server's native door passing the deployment's agency verifier (`ca2e45e2e2`), with the `mint_agency_approval` example (`2f08af47f2`). The head `e5231888ab` adds documentation only. | `2f08af47f2` |
| P-LIVE | Platinum, `feat/design-lab-1.0`: the two ignored live tests that drive Platinum's client and the mounted Lab against a running Theorem server, the commit that adds this key | see `git log --grep "reach a running Theorem"` |
| P-IO | Platinum, `feat/design-lab-1.0`: the Lab collects Theorem's answers on the UI thread as the controller does, so no network answer wakes a UI task from the IO thread, the commit that adds this key | see `git log --grep "collect Theorem's answers on the UI thread"` |
| P-SHORTID | Platinum, `feat/design-lab-1.0`: the Lab and Settings name a design revision by its digest instead of its `dl1-sha256:` prefix | `e6f5c31` |
| P-PL07 | Platinum, `feat/design-lab-1.0`: the Lab composes patterns in Theorem and shows their reuse (closeout step 6, PL-AT-07), the commit that adds this key | see `git log --grep "compose patterns in Theorem"` |
| P-LIFE | Platinum, `feat/design-lab-1.0`: the client's validate, compare, preview and cancel_preview, and the local stand-in's publish, proposal, preview and receipt lifecycle with the service's refusal codes (closeout step 6) | `169d15d` |
| P-SEND | Platinum, `feat/design-lab-1.0`: the Lab checks, compares, previews and publishes the draft in Theorem and reads the shared design's receipt (closeout step 6); `2349a13` adds the live client test | `f89a5d8` |
| P-CMP | Platinum, `feat/design-lab-1.0`: the client and the Lab take a comparison whose features Theorem could not measure | `5bf0827` |
| T-CMP | Theorem, `feat/pattern-language-1.0`: `compare` reports unmeasured features with the reason instead of refusing the call | `cca338f987` |
| T-FMT | Theorem, `feat/pattern-language-1.0`: `theorem-design-language` formatted with rustfmt (closeout step 7) | `7d061825fe` |
| P-FMT | Platinum, `feat/design-lab-1.0`: the vendored copy and its pin moved to T-FMT | `fe08ffd` |
| T-CLIP | Theorem, `feat/pattern-language-1.0`: the lane's three clippy findings fixed; the files the lane adds formatted, and its own hunks in three existing files (closeout step 7) | `97d4a9d8d9` |
| T-CLI | Theorem, `feat/pattern-language-1.0`: `cli-surface.generated.json` regenerated (closeout step 7) | `1afef3de29` |
| W | Theorem UI, `feat/design-lab-web-consumer` | `c49c0cf8` |
| W-E2E | Theorem UI, `feat/design-lab-web-consumer`: the Settings, Appearance route mounted under Vite in Chromium, checked by computed color and painted pixel (closeout step 7) | `e0913c6a` |
| P-TOKENS | Platinum, `feat/design-lab-1.0`: the Lab's chrome geometry from theme and rem tokens (closeout step 7) | `67a209a` |
| P-WINDOW | Platinum, `feat/design-lab-1.0`: whole Lab windows, light and dark, wide and narrow, on Metal, and the GPU harness opening a Lab window in the app's appearance (closeout step 7), the commit that adds this key | see `git log --grep "whole Lab window"` |

Commands for P run from `apps/platinum-desktop`, on macOS 27 (Darwin 27.0.0), Apple silicon,
Rust 1.100.0. Each one sets `CARGO_TARGET_DIR` to a dedicated target directory.

## Suite totals at these revisions (2026-12-08)

| Suite | Command | Result |
| --- | --- | --- |
| P, mounted UI | `cargo test --locked -p platinum-desktop --test ui` | At P-GLASS and at P-PL: 59 passed, 0 failed, 1 ignored. At `b0130bb`: 56 passed (57 at `2220bc3`). The ignored test is `pass4_at_23_smoke_t3_replay_...`, a Pass 4 T3 oracle smoke test that needs `PLATINUM_T3_ORACLE_REPO`; it predates this spec. |
| P, desktop library | `cargo test --locked -p platinum-desktop --lib` | 20 passed (P-GLASS, adding the 3 `design_paint` outline tests); 17 passed (P-PL) |
| P, design store | `cargo test --locked -p platinum-core --test design_store` | 5 passed (P-PL) |
| P, core library | `cargo test --locked -p platinum-core --lib` | 62 passed (P-PL), including the 2 `design_infer` tests |
| P, Theorem client | `cargo test --locked -p platinum-theorem --lib` | 22 passed (P-PL), including the 5 `pattern_language` tests |
| P, Metal | `PLATINUM_GPU_EVIDENCE=1 cargo test --locked -p platinum-desktop --test gpu` | At P-GLASS: 19 cases, 18 passed, 0 failed, 1 blocked (`GPU-AT-03-ladybird`). At `b0130bb`: 17 cases, 16 passed, 1 blocked. |
| P, production dependencies | `cargo tree --locked -p platinum-desktop --edges normal` | 0 forbidden crates |
| W, web consumer | `bun test src/lib/design-projection.test.ts src/routes/settings/appearance.test.tsx` | 9 passed, 0 failed, 123 assertions |
| W-E2E, real browser | `E2E_CHROMIUM="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" bun run e2e:design-projection` (1280 × 900, device scale 1, sRGB color profile) | 13 of 13 checks passed. Report and the three screenshots are in W at `docs/plans/evidence/design-projection/`. |
| T-IR | `cargo test --offline --locked -p theorem-design-language`, rerun at `50ef07de97` (the crate is unchanged since `732db3ee30`) | 59 lib, 4 `inference`, 7 `material` and 13 `properties` tests passed, 0 failed |
| P at P-CMP | `cargo test --offline --locked -p platinum-desktop -p platinum-theorem`; clippy `--all-targets` on both | `platinum-desktop` 20 lib; `--test ui` 72 passed, 1 failed, 4 ignored (the Pass 4 smoke test and the three live Lab tests). The failure is the known SCM race (`multi_repo_git_selected_hunk_commit_and_stale_head_refusal`, `index.lock` exists), which passed 3 of 3 run alone. `platinum-theorem` 26 lib, 39 `owner_contract`, 2 ignored (live). Clippy reported nothing. |
| T-CMP | `cargo test --locked -p theorem-pattern-language` (pooled slot-1, shared with another live checkout) | 4 lib and 29 integration passed, 0 failed, 0 doctests. Built in 57 min 54 s. |
| P at P-TOKENS and P-WINDOW | from `apps/platinum-desktop`, `CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=4`: `cargo test --offline --locked -p platinum-desktop --lib`, `--test ui`, `PLATINUM_GPU_EVIDENCE=1 ... --test gpu`, `cargo check ... --example design_lab_profile`, `cargo clippy ... -p platinum-desktop --lib --tests --examples` | At P-TOKENS: 20 lib; `--test ui` 74 passed, 0 failed, 4 ignored; the example checks; clippy reported nothing. At P-WINDOW: `--test gpu` 20 cases, 19 passed, 0 failed, 1 blocked (`GPU-AT-03-ladybird`); clippy reported nothing. |

The Metal evidence (`evidence/gpu/acceptance.json` and the collages) was written from the tree
committed as `b0130bb`. At `1298909`, a second evidence run reproduced all four workbench collages and
every glass and Lab collage byte for byte. Only device and texture identities and the second Lab
particle count (378,475 vs 378,300) changed in the record.

At P-GLASS the record was rewritten by a full evidence run of the `f87029c` tree. It adds
`DL-GLASS-lab` and `DL-GLASS-workbench` and five collages. Every collage committed before is
byte-identical. In `GPU-AT-02-lab` the stage sits 36 pt lower (y 291.5, under the new "Behind the
composer" row) and the second particle count is 378,536.

At P-WINDOW the record was rewritten by a full evidence run. It adds `DL-LAB-window` and its four
whole-window frames. The five Lab collages changed; every workbench and GPU collage is
byte-identical. Two changes moved them. P-TOKENS puts 1 rem (14 pt) instead of 16 pt around the
stage, so the composer specimen sits at x 263.5 instead of 264.5. And the GPU harness now opens a
Lab window in the app's appearance, as `WorkbenchView::new` does in the app: before, a Lab opened on
its own drew in the kit's default theme at 16 px text. With the rem-based panes that hid the library
in `GPU-AT-02-lab`'s 1280-wide window (the stage moved to x 16 in a run without the fix); with it,
the stage is at x 245 (the 231 pt library and the 14 pt pad), and the GPU mode's skin draws in the
app's dark appearance. The three glass collages are byte-identical between the runs with and
without the harness change, so the token change alone moved them. Each was viewed again
(`FIDELITY-SEAL.md`).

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
- **M7:** the Lab's `infer_capture` returned the shape inference without the material inference,
  as before P-PL. Both `design_infer` core tests failed, and
  `design_lab_understand_keeps_the_materials_one_capture_allows` failed with
  `[Estimate { name: "material", value: "pigment", origin: Observed }]`.
- **M8:** the Understand title went back to `"{count} shape candidate(s), {:?}"` over the fitter's
  `Method`, which printed the whole struct. The test's positive control ("shape candidate" is
  painted text) passed, and `design_lab_understand_keeps_the_materials_one_capture_allows` failed
  with "the method is described in words, not as a debug dump".
- **M9:** the role path drew no backdrop (the glass branch of `RoleSurface::paint_material` skipped
  `paint_backdrop`). Both role cases failed: `DL-GLASS-lab` with "blur 16 did not soften the
  backdrop: energy 0.0041618594 vs 0.0041618594 at blur 0", `DL-GLASS-workbench` with "edge light
  0.8 lit only 0 rim pixels".
- **M10:** the role path sent no outline, so the pass fell back to the rounded rectangle. Only
  `DL-GLASS-lab` failed: "the superellipse composer's glass changed 15184 pixels outside its
  outline".
- **M13:** the workbench's surface observer no longer ended a workbench preview when the Lab was
  left. `dl_at_13_leaving_the_lab_by_any_path_ends_its_workbench_preview` passed its Escape round
  (the control) and failed the Settings round: "Settings: the workbench preview ended with the
  Lab".
- **M14:** the observer no longer returned focus after the Lab was left. The same test failed
  reopening the Lab by its key after the Settings round: "missing ElementId
  Name("design-lab-scope-workbench")".
- **M15:** `chosen()` painted the selection without the pressed state.
  `design_lab_segmented_choices_announce_their_selection` failed after its positive control:
  "design-lab-mode-make announces its selection", left `None`, right `Some(true)`.
- **M16:** `chosen()` announced every choice as pressed. The same test failed: "design-lab-mode-graph
  announces its selection", left `Some(true)`, right `Some(false)`.
- **M17:** `compose_role` kept the result's node ids for the role's nodes (`inferred.shape` and so
  on). Only `composed_roles_keep_their_own_nodes` failed: composing a popover capture after a
  composer capture changed the composer.
- **M18:** `compose_role` copied the result's inputs instead of keeping the recipe's own (its
  light). `composing_a_capture_changes_only_its_role` failed: the composed elevation was not lit by
  the design's `light`. `composed_roles_keep_their_own_nodes` failed: recomposing left a node
  behind.
- **M19:** a result's role pin replaced the recipe's pin for both schemes. Only
  `composing_merges_pins_and_skips_what_matches` failed: the dark pin was lost.
- **M20:** the card's Apply replaced the whole design, as the old Use did.
  `design_lab_applies_a_capture_to_its_role_and_replaces_only_on_request` passed its positive
  controls (the result's palette and global pins differ from the design's) and the preview checks,
  then failed: the palette changed.
- **M21:** the card's Replace composed instead. The same test failed at its last step: the design
  was not the result.
- **M22 to M26** (closeout step 3, the store): no program check, no base check before the write, a
  readback from memory instead of disk, a write silently skipped, and a user authority in place of
  the service's. Each failed the new `design_store` tests at `0f2e352`, as that commit records; the
  failure messages were not kept.
- **M27:** the Lab's Apply took the store's current base at apply time instead of the base seen
  when Theorem was read. `step_3_the_lab_previews_and_applies_the_workbench_scopes_design` failed
  at its stale step: "expected a stale-base refusal, got Some(Ok(ApplyReceipt { ... }))", the
  design activated here silently replaced.
- **M28:** `read_shared` took the program id from the fetched revision instead of the selection.
  The same test failed at its mismatch step: the refusal "is not the program the workbench scope
  selected" was never shown, because the swapped program then matched itself.
- **M29 to M34** (closeout step 6, crop before transfer) were run by one script that copies each
  file, mutates it, runs `cargo test --locked -p platinum-desktop --test ui -- step_6`, and restores
  the copy, checked with `cmp`. All six failed `step_6_the_lab_sends_only_the_selection_and_keeps_its_evidence`,
  and all files were restored. The log kept the failing assertion of each; the left and right
  values of M29 to M31 were not kept.
- **M29:** "Ask Pattern Language" sent the original image instead of the cropped selection. The
  test failed where it decodes what the stand-in received: the image was not 100 × 100.
- **M30:** the PNG probe skipped the pixel limit. The 5000 × 5000 header-only file was accepted as
  a capture and only failed later, in decoding, so the refusal left a capture behind: "nothing is
  kept" failed.
- **M31:** the file was opened before its length was checked. The write-only test file then
  failed with a permission error instead of the size refusal, so the reason did not contain "the
  Lab reads images up to 18874368 bytes".
- **M32:** a refused `infer` dropped the import receipt as well. "expected the import with a
  refused inference, got Some(Done(Err("infer was refused (unsupported_operation): ...")))".
- **M33:** local analysis always ran on the whole capture. **M34:** ending a drag did not rerun
  the analysis. Both failed at the same step: "the selection holds no surface; analyzing it should
  say so", because the analysis still described the whole image.
- **M35 to M39** (closeout step 6, destination and stale answers) were run by the same kind of
  script; each failed `step_6_the_lab_names_its_destination_and_drops_a_stale_answer`, while
  `step_6_the_lab_sends_only_the_selection_and_keeps_its_evidence` kept passing, and all files
  were restored.
- **M35:** a Pattern Language answer was used whatever the destination. "an answer from "Local
  Theorem" was used after the Lab switched environments".
- **M36:** a shared-design read was used whatever the destination. "a shared design read from
  another environment was used".
- **M37:** Preview skipped the destination check. The notice was "Previewing the shared design
  "Shared calm" on the workbench. Nothing is applied yet." instead of the refusal.
- **M38:** Apply skipped the destination check. "expected the apply to be refused, got
  Some(Ok(ApplyReceipt { ... }))": the design read from "Local Theorem" became this Mac's active
  design while the Lab sent to "Other Theorem".
- **M39:** the destination left out the connection generation. Connecting the same environment
  again while it answered was not noticed: "an answer from a superseded connection was used".
- **M40 to M42** (closeout step 6, answers stored behind a fetch handle) were run by the same
  kind of script against `pattern_language.rs`. Each ran `owner_contract -- pattern_language_spill`
  and `--test ui step_6_the_lab_reads_back`; both failed under each mutation, and the file was
  restored byte for byte.
- **M40:** the client did not read a stored answer back, as before this change. Three client
  tests failed with "read back: Spilled { operation: "generate", uri: "tool-blob:1", bytes: 2725 }"
  (the within-budget control kept passing), and the mounted Lab showed "the inspect result (551
  bytes) was stored as tool-blob:1 instead of returned".
- **M41:** only the first page was read. "the stored generate result tool-blob:1 read back 4 of
  2725 bytes" (client) and "read back 97 of 551 bytes" (mounted).
- **M42:** the digest was not checked. The wrong-digest client test got `Ok` with the recipe, and
  the mounted Lab used the shared design: "expected the corrupt answer refused, got
  Some(Done(Ok(SharedDesign { ... })))". The other client tests kept passing.
- **M43 to M46** (closeout step 6, visual alternatives) were run by one script that copies
  `design_lab.rs`, applies each mutation, runs `--test ui step_6_result_cards`, and restores the
  copy; the file's digest matched after the run. Each failed the test.
- **M43:** the card drew no pictures. "missing ElementId Name("design-lab-candidate-0-now")".
- **M44:** the previews were not cleared when the design changed. After Apply the card still drew
  the stale "After Apply": "nothing is left to apply, so there is no After Apply".
- **M45:** "After Apply" was resolved from the whole result instead of the composition. "After
  Apply keeps the palette, so it is not the whole result".
- **M46:** the cache ignored the result and kept a card's previews across captures. After the
  second capture the card still drew the first result, which Replace had made the design: the
  positive control "the new capture's result is not the design" failed.
- **M47 to M54** (closeout step 6, PL-AT-07 through the Lab; M55 below is P-SHORTID's) were run by one script that copies
  `design_lab.rs`, applies each mutation, runs `--test ui pl_at_07_the_lab_composes` (M53: `--lib
  slugs_are_stable`), and restores the copy; the file's digest matched after the run. Each failed.
- **M47:** an answer from a destination the Lab no longer sends to was used. "a composition saved
  in "Local Theorem" was used after the Lab switched environments".
- **M48:** every part was sent inline, starters included. The request no longer named the two
  `starter` parts.
- **M49:** the parts were sent in reverse order. The request named raised-functional-surface first.
- **M50:** the reuse ignored each size and resolved at the default one. Toolbar drew
  `[10, 10, 10, 10, 10]` instead of `[7, 8, 9, 6, 10]`.
- **M51:** Apply did nothing. The recipe's last applied pattern was `None`.
- **M52:** the gate refused only an empty list instead of fewer than two parts. The test's first
  form only clicked the button, which the kit disables with one part, and M52 survived it. The test
  now also calls `compose_patterns` directly (the Enter path), and M52 fails it: one part was
  composed.
- **M53:** `short_id` stripped only `sha256:`, as before P-SHORTID. `slugs_are_stable` got
  "dl1-sha256:2".
- **M54:** the reuse applied the pattern again when the recipe already held it. After Apply the
  card's program changed: `dl1-sha256:7842af4a…` against `dl1-sha256:19d13f33…`.
- **M55:** the old `short_id`, applied to P-SHORTID's tree by a copy-mutate-restore command (the
  digest matched after it). `design_revisions_are_named_by_their_digest_in_the_lab_and_settings`
  failed: "the Lab's revision row is named by its digest", left 0, right 1.
- **M56 to M60** (closeout step 6, Platinum's lifecycle client and stand-in) were run by the same
  copy, mutate and restore script against `--test owner_contract pattern_language_lifecycle`
  (5 tests), on the tree that became P-LIFE before its last test edit. The line numbers below are
  that tree's; each is named by the assertion it now sits at. Each mutation failed.
- **M56:** the stand-in ignored the expected base. Both the proposal and the preview tests failed at
  their first `expect_err`, the `stale_base` refusal ("the workbench is at rev-1").
- **M57:** the client always sent `workbench: true`. The preview test failed at
  `assert!(!staged.workbench)`.
- **M58:** closing a closed preview wrote again. The preview test failed at "closing again writes
  nothing".
- **M59:** the stand-in skipped the expiry check. The proposal test failed at the `expect_err` for
  "already expired".
- **M60:** the stand-in skipped the nonce check. The proposal test failed at the `expect_err` for
  "the seeded activation used this nonce".
- **M61 to M67** (closeout step 6, the Lab's service operations) were run by the same script against
  `--test ui pl_at_09_the_lab`, on P-CMP's committed tree; afterwards `git status` showed
  `design_lab.rs` unchanged. Each mutation failed. For M66 and M67 the runner exited 99, not 101:
  its disk guard stopped cargo when the SSD fell under 900 MiB, after the test had already panicked
  at the line given.
- **M61:** the Lab forgot the revision the person read and staged against Theorem's current one.
  "a preview against a revision Theorem left was staged".
- **M62:** the Lab always asked for the whole workbench. `assertion failed: !preview.result.workbench`.
- **M63:** the Lab showed answers from an environment it had left. "an answer from another
  environment was shown", with the publish answer saved in "Local Theorem".
- **M64:** compare sent Calm as `a` instead of the revision the person read. The exact compare
  request did not match.
- **M65:** the Lab staged a second preview while one was open. In the first run M65 survived: the
  test only clicked the button, which the kit disables while a preview is open. The test now also
  calls `stage_preview` directly and checks that the open preview is still the one staged, and M65
  fails it: "a second preview was staged while one is open: Some(Running)".
- **M66:** the Lab closed a preview from another environment. "expected the open preview, got
  Some(Running)".
- **M67:** Check validated Calm instead of the draft. The exact validate request did not match.

The first full evidence run at P-GLASS changed the committed `glass-grid`, `glass-grid-story` and
`glass-fallback-reduced-transparency` collages (13,915, 27,559 and 55,129 pixels), all in text. Run
alone, `GPU-AT-05` and `GPU-AT-06` reproduced them exactly; paired with each earlier case in turn,
only `DL-GLASS-lab` changed them. Importing a design in the Lab writes its font size into the kit's
global theme, the same leak the workbench case had (below). The Lab case now restores that theme.
In the same pairing the change went from 13,915 pixels to 0.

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

The screenshot generator now also draws the role glass in whole windows, because the Metal cases
crop to the composer. It reports the host's backdrop capability the way `main.rs` does once its
window is open; before, every design in its shots resolved as if the renderer sampled nothing. Its
Lab scroll point now scales with the window. Each glass shot prints the renderer's counters for
the frame it captured:

| Shot | Window | Backdrops sampled | Tint fallbacks |
| --- | --- | --- | --- |
| 26, the composer's glass over stripes, light | 1440 x 900 | 3 | 0 |
| 27, the same in dark | 1440 x 900 | 3 | 0 |
| 28, the thread with the candidate staged on the whole workbench | 1440 x 900 | 1 | 0 |
| 29, the Lab in a wide window | 1920 x 1200 | 3 | 0 |

The Lab samples three backdrops because the composer's material is shared with Input and Popover,
whose specimens take it too. Shot 25 is the 880 x 560 minimum. The shots are under
`/Volumes/SSD Samsung/lanes/design-lab-1.0/screenshots/b69c072-glass/`, outside the repository, and
are not evidence for any row. Clippy on the generator's target reports no warnings.

Shot 28 found a defect, now fixed. The thread showed the workbench preview because `select_thread`
left the Lab without the demotion that Back and Escape apply; the app menu, the palette and the
sidebar left it the same way. Leaving the Lab also left keyboard focus on the unmounted Lab, so the
workbench's keys stopped working until something was clicked. The workbench's surface observer now
notices the Lab being left by any path: it ends a workbench preview chosen there and returns focus to
the surface that replaced it. A preview staged on the workbench from outside the Lab, as an agent's
late preview is (`DL-AT-10`), is not the Lab's and stays.
`dl_at_13_leaving_the_lab_by_any_path_ends_its_workbench_preview` leaves the Lab by Escape (the
control), Settings and Home, reopening it by its key each round. Before the fix it failed the
Settings round: "Settings: the workbench preview ended with the Lab". After it, `--test ui` passed 63
with 1 ignored, `--lib` passed 20, and the GPU cases `DL-AT-13-workbench` and `DL-GLASS-workbench`
passed. M13 and M14 above are its mutations. Shot 28 now stages the candidate on the workbench
after leaving the Lab, the outside path; rerun after the fix, it sampled 1 backdrop with 0 tint
fallbacks, and shots 26, 27 and 29 sampled 3 each with none. That run is under
`/Volumes/SSD Samsung/lanes/design-lab-1.0/screenshots/lifecycle-fix/`.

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
- **real browser:** the real Settings, Appearance route and the app's own stylesheet, served by
  Vite and drawn by Chrome. It reads the color each token resolves to and the painted pixel of a
  screenshot. It is the route alone, not the whole app shell or a deployed build.
- **in-process service:** the real service, session and store, called in the test's process (for
  the native door, through `call_tool_native`). It is not the HTTP route and not a running server.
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
| DL-AT-15 (conversation, terminal, draft, focus) | DL-011 | P | `cargo test --locked -p platinum-desktop --test ui dl_at_10_15` | mounted native | Across preview, activation and restore: same conversation, no duplicate thread, same terminal ID, PTY process alive, draft and focus kept. | pass | Covers these four of the row's six preserved things. The active run and the Ladybird page are the next two rows. |
| DL-AT-15 (active run) | DL-011 | P | none | none | Not run. | not run | The fixture has no live model run, so there is no active run ID to keep across preview, activation and restore. It needs a test that starts a run (a scripted model) before the preview. |
| DL-AT-15 (Ladybird page and lease) | DL-011 | combined (`34f9557`) | `cargo test --locked -p platinum-desktop --features ladybird-presence --test ui dl_at_15_ladybird` | mounted native, live Ladybird | The mounted presence browser opens a page served from a loopback listener and marks its script state. A workbench preview, its cancel, a Lab activation and a restore each leave the same continuity record, co-browse lease, navigation and process generations, frame generation, URL and title, with no crash, the script state intact and no second request to the server. Mutations: reopening the page after activation, and a script-driven reload, each fail the check after activation. | pass | On the combined branch only: P's head has no Ladybird crate. Ladybird 2026.49.1 from `/Applications/Ladybird.app` (see "Ladybird on this Mac" below). Since `69a3655` the presence browser starts on its direct surface; the row passed again there (`--test ui`, 75 passed at `a273581`). It checks continuity, not pixels: the direct surface's drawing is GPU-AT-03 (presence pane). |
| DL-AT-16 | DL-012 | P, W, W-E2E | `cargo test --locked -p platinum-desktop --test ui dl_at_16`; `... --test design_store dl_at_16`; in W: `bun test src/lib/design-projection.test.ts src/routes/settings/appearance.test.tsx` and `bun run e2e:design-projection` | mounted native, filesystem, real web, real browser | The bundle round-trips pins, patterns and opaque fields without executing them. The web export equals the projector's output. W applies it through its Settings route with an explicit unsupported-effect report. Fixture sha256 `e9a843fdbd630dde3b8c62bae1a34bdd68d9ee468f9d3f6140d2552edf6ae86d`. | pass | happy-dom proves attributes, not pixels. At W-E2E the browser check closes that for the route: in light and dark, all 36 tokens resolve through `palettes.css` to the design's colors, the ground's screenshot pixel is within 1 per channel of `surface-neutral`, and the liquid popover gets its backdrop blur. A contrast-refused design shows its message and changes no color. Failing before: at `90b21a3b`, before the import, it exits 1. Two stylesheet mutations, each restored, fail it while the 9 bun tests still pass: light `surface-neutral` read from `surface-composer` (11 of 13) and dark `redwood-ink` read from `redwood` (12 of 13). A first light mutation to `surface-sidebar` survived because the fixture gives both the same color, so it was equivalent. The check covers the route, not the whole app shell, and Chrome only. Refraction parity is reported unsupported, never claimed. |
| Presentation tokens and whole windows (closeout step 7) | DL-008 | P-TOKENS, P-WINDOW | `cargo test --locked -p platinum-desktop --test ui design_lab_panes_scale_with_the_text_size`; Metal case `DL-LAB-window` (`PLATINUM_GPU_CASES=DL-LAB-window`) | mounted native, native GPU | Mounted at 1800 x 1200, the library and inspector are 1.5 times as wide at 21 px text as at 14 px, and at 21 px a 1440-wide window hides the library. Failing before: with `design_lab.rs` as at `bc8ad16` (last changed at P-CMP, `5bf0827`) swapped in and restored in one command, "the library does not follow the text size: 232 wide at 14 px, 232 at 21 px". On Metal, the Lab in light and dark at 1440 x 900 and 1024 x 700: every pane starts inside the window, library, stage, panel and inspector do not overlap, the library shows only in the wide window, the mode panel is beside the stage when wide and below it when narrow, and 57 to 65% of each frame is its appearance's background (white in light, 17, 18, 20 in dark). Frames `evidence/collages/lab/window-{wide,narrow}-{light,dark}.png` (hashes in `FIDELITY-SEAL.md`). Controls, each on a copy of `design_lab.rs` restored by hash: W1, the compact width at 200 rem, fails "wide light: the library is hidden in a 1440 x 900 window"; W2, the Lab's root on black instead of the theme background, fails "wide light: 1.3% of the window is the light background [255, 255, 255]". | pass | The panes' bounds and the background are measured; the rest of each frame is for a person to look at, and no frame is sealed. Offscreen windows at backing scale 2. The narrow window leaves an empty strip of about 160 pt between the stage and the inspector (Known gaps). |

## GPU

Native GPU rows come from one run of
`PLATINUM_GPU_EVIDENCE=1 cargo test --locked -p platinum-desktop --test gpu`. Its measured record is
`evidence/gpu/acceptance.json`. Sources, licenses and reference hashes are in
`evidence/LEDGER.md`.

| Test | Req | Rev | Case | Oracle | Result / artifact | Status | Limitations |
| --- | --- | --- | --- | --- | --- | --- | --- |
| GPU-AT-01 | GPU-001, GPU-002 | P | `GPU-AT-01` | native GPU | The custom surface is drawn on GPUI's own device and queue, oriented correctly, with no CPU readback beyond the counted capture. | pass | Offscreen. The on-screen present path is GPU-AT-08 live. |
| GPU-AT-02 | GPU-002, GPU-003 | P | `GPU-AT-02a`, `02b`, `02c`, `02-lab` | native GPU, mounted native | Story: particles animate beside working controls; bounds, clipping, edges and z-order hold; resize and scale changes work.<br>Native Lab (`02-lab`, 1280 x 800 window, stage at 248, 291.5, 480 x 240 pt at P-GLASS): frames 400 ms apart differ in 406,765 and 378,536 pixels; 3 command buffers in 3 frames; 0 differing pixels and 0 command buffers while paused, still composited; the static skin re-encodes 0 in 4 frames with 220 distinct colors, and its button works; 0 custom work before the mode opens and after it is left.<br>Mounted (`gpu_003_...`): every control is driven, and at the 880 x 560 minimum window the stage and controls stay inside the window. The controls wrap below the stage, scroll into view, and still pause the field.<br>Collages `evidence/collages/lab/gpu-particles.png`, `lab/gpu-skin.png` (hashes in `FIDELITY-SEAL.md`). | pass | Sequence frames, not video. The on-screen window is not exercised (see GPU-AT-08). |
| GPU-AT-03 (two windows) | GPU-002, GPU-007 | P | `GPU-AT-03` | native GPU | Two windows, then close and reopen: no wrong-context textures, no stale frames, no premature release. | pass | Offscreen windows. |
| GPU-AT-03 (Ladybird frame lease) | GPU-007 | combined (`116a06e`) | `PLATINUM_GPU_CASES=GPU-AT-03-ladybird cargo test --locked -p platinum-desktop --features ladybird-presence --test gpu` | native GPU, live Ladybird | The hub's zero-copy IOSurface backing stores, published into the presence lane's `MetalIosurfaceBridge` and drawn by this renderer as `surface(CVPixelBuffer)` in two windows, each window's reader lease being its surface's release value. Frame 1 stays drawn in window B after window A moves to frame 2; its backing store returns to Ladybird exactly once after the last reader is gone, and a second retire releases nothing; closing a window returns its lease; a reopened window's first frame is current; 5 of 5 reader leases return. Glass over the frame is refused (`BackdropOverExternalSurface`, counted in `backdrop_fallbacks`) while control glass over GPUI content samples. Mutations: dropping the surface's content region draws the slack instead of the page; retiring a slot regardless of its readers releases frame 1 while window B reads it. Both fail the case. | pass | Offscreen windows; the capture waits for the GPU, so the hold until GPU completion is proven by the renderer's `surface_release_waits_for_the_gpu_to_finish_the_frame`, not here. The test's lease guard models the product path, which does the same since `69a3655` (next row). Built without the feature, the case reports itself blocked and names the feature. 3 of 3 runs passed. |
| GPU-AT-03 (presence pane) | GPU-007, DL-011 | combined (`a273581`) | `PLATINUM_GPU_CASES=GPU-AT-03-presence cargo test --locked -p platinum-desktop --features ladybird-presence --test gpu` | native GPU, live Ladybird, mounted native | The product's `PresenceBrowserView`, mounted in a 520 x 900 Metal window over a live hub (a 320 x 200 view at 2x). A new view presents through `DirectGpuiSurface`. Frame 1, an emerald page in a 576 x 456 padded backing store, fills the pane at 278 x 174 logical px (fill 1.0; the pane is 174 tall; aspect within 3% of 320 x 200), drawn as 1 buffer-backed surface. While it is drawn its lease guard has 4 holders, so the scene holds a clone as the surface's release value. After frame 2 (crimson) is presented and drawn the same way, frame 1's guard reaches 0 holders and its backing store returns exactly once (`releases_sent` + 1, no duplicates). Failing before: with the default unchanged the case fails "a new presence view presents through FallbackCpuRenderImage, not the direct surface". Mutations, each restored by hash: M1, the default back to the readback, fails that message; M2, no content region, fails "the #129944 page is 76 logical pixels tall in a pane 174 tall"; M3, no release value, fails "frame 1's lease guard has 2 holders after the window drew it"; M4, the vendored fit sized by the buffer, fails "the #129944 page is drawn 220x174 (aspect 1.264), the presented frame is 320x200". | pass | Offscreen windows. In test mode the window redraws as soon as the view moves to frame 2, so the release follows at once here; that the renderer holds the value until the command buffer completes is the vendored renderer's `surface_release_waits_for_the_gpu_to_finish_the_frame`. Glass over this pane is refused by the renderer's exclusion for buffer-backed surfaces (previous row); this case does not put glass over it. Built without the feature, it reports itself blocked and names the feature. |
| GPU-AT-04 | GPU-004 | P | `GPU-AT-04a`, `04b`, `04c` | unit/property, native GPU | The CPU Sdf2d translation matches independent analytic distances. The GPU material matches the committed CPU references within 3 per 8-bit channel. A live recipe edit replaces only the program buffer, with no rebuild. | pass | Translated from Makepad `15cf31c` (MIT). Arbitrary Makepad DSL is unsupported. |
| GPU-AT-05 | GPU-005 | P | `GPU-AT-05` | native GPU | A moving grid behind glass bends only inside the material. Only the earlier scene prefix is sampled, with no self-feedback or overlay sampling, and text stays as sharp as on the opaque fallback. | pass | Offscreen compositor capture. |
| GPU-AT-06 | GPU-006 | P | `GPU-AT-06`, `GPU-HOST`; ui `design_host_backdrop_capability_reaches_the_lab` | native GPU, mounted native | Reduced transparency, an unsupported renderer and a device error each activate a named fallback that keeps focus, input, status and contrast.<br>`gpu::design_host()` reports `backdrop` only while glass can sample. The appearance owner and the Lab re-resolve when it changes (mutation-checked). | pass | Contrast is tested on the committed worst-case backdrops. |
| Role glass, Lab (closeout P0) | GPU-005, GPU-006, DL-004 | P-GLASS | `DL-GLASS-lab`; lib `design_paint::tests` (3) | native GPU, unit/property | The Lab's composer specimen (1280 x 800, composer at 264.5, 232, 460 x 132 pt) paints the design's glass through the backdrop pass, over the stage's high-contrast stripes. One parameter changes at a time. Blur 0 vs 16: band energy 0.0041619 vs 0.0000256, 0 pixels changed in the ring outside the outline. Refraction 0 vs 12: 40,375 rim pixels change, 0 deep inside, 0 outside. A superellipse composer: 0 pixels outside its outline, 220,361 inside. Moving the stripes changes 33,440 glass band pixels and 0 pigment band pixels (54,384 in the ring around the pigment, the positive control). A repaint differs by 0 (no self-feedback). Text over the glass holds 7.05:1 against the darkest and lightest sampled pixels. Reduce transparency in the Lab, an unsupported renderer and the opaque override each name their fallback in `design-lab-material-status`, with 0 captures; restored, glass captures again. At backing scale 1 the blur still separates (0.0083347 vs 0.0000513) with 0 outside. A second window over a plain stage reads energy 0 while the first reads 0.0041619. The outline is the design's own (unit tests: moved into the window exactly; a 1,000-point outline decimated within 0.5 px; a boolean shape sends none). Collages `evidence/collages/lab/glass-*.png`. M9 and M10 fail it. | pass | Offscreen windows. Only glass samples the scene. Frost in the design language carries a role and an opacity and no optical parameters, so it paints a translucent tint, samples nothing, and says so. Paper grain is named as not drawn, and is not drawn. |
| Role glass, workbench (closeout P0) | GPU-005, GPU-006, DL-010 | P-GLASS | `DL-GLASS-workbench` | native GPU | A real thread on a loopback Theorem; a glass candidate previewed in the workbench (composer surface at 428, 659.5, 672 x 106 pt). The glass composer differs from the pigment candidate in 269,920 pixels inside it and 0 away from it, with 1 capture (0 for the committed and pigment frames). Edge light 0 vs 0.8 at blur 16, refraction 8: 246 rim pixels change, all brighter, none darker; 0 deep inside; 0 outside. System reduce transparency: 0 captures. After Cancel, 0 pixels differ from the committed frame. Collages `evidence/collages/workbench/composer-glass.png`, `composer-edge-light.png`. M9 fails it. | pass | The workbench composer sits below the transcript over the plain ground, so its glass samples a uniform scene and blur and refraction cannot show there; they are measured in the Lab case. The rim light is 1.5 device px wide and clamps at white, which bounds the rim count. Offscreen windows. |
| GPU-AT-07 | GPU-007 | P | `GPU-AT-07` | unit/property, native GPU | Oversized textures, excess particles, graph depth and iterations, unauthorized samples and code imports are refused before work. Stale results never install. Allocation is bounded and idle encodes nothing. | pass | none |
| GPU-AT-08 (offscreen) | GPU-008 | P | `GPU-AT-08-offscreen` | native GPU | Offscreen: per-state p50, p95 and p99 for CPU, encode, UI and GPU. No custom-pass or backdrop work in the disabled and native-only states, and real work in the other three. | pass | Thresholds are not owner-approved. |
| GPU-AT-08 (live) | GPU-008 | P | `cargo run --locked -p platinum-desktop --example design_lab_profile` | native GPU | Not measured: present intervals and dropped frames on screen. | blocked | The session was locked and the display asleep (`evidence/gpu/profile.md`). Closeout runs it only when the machine is unlocked and free; it never unlocks the machine or deletes caches to force it. |
| GPU-AT-09 (production dependencies) | GPU-001, GPU-008 | P | `cargo tree --locked -p platinum-desktop --edges normal`, the guard pattern from `scripts/bundle-macos.sh` | filesystem | 1297-line production tree, with 0 matches for servo, gstreamer, ladybird, t3-server, gpui-fast, theoremweb, platinum-t3-bridge or axum. | pass | The default production tree only. |
| GPU-AT-09 (Ladybird feature and frame lease) | GPU-001, GPU-008 | combined (`a273581`) | the presence-feature suite (see "Ladybird on this Mac"); `GPU-AT-03-ladybird` | native GPU, live Ladybird | With this lane's renderer patches: the presence-feature build and its tests, PTL-AT-02, PTL-AT-03, PTL-AT-04/05/11/14 and PTL-AT-18 included, and the Ladybird frame-lease regression. At `a273581`: the suite passes, `ladybird_live_and_metal` passed 21 of 21 runs, and the Metal suite with the feature passes 21 of 21 cases. | pass | Re-run at `a273581` (see "The presence browser on its direct surface"). At `116a06e` it was flaky: PTL-AT-02's direct-hub case failed 3 of 19 runs, reading white where the page is emerald, because the hub could return a frame presented before the page painted. Neon fixed that frame selection at `c84dd23`. 21 passing runs bound the remaining failure rate; they do not prove it zero. |
| GPU-AT-09 (legacy GPUI and bundle) | GPU-001, GPU-008 | P | none | filesystem | Not run. | not run | No legacy GPUI 0.3.9 regression run exists on this head. The bundle script was not run (it signs). |

## Pattern Language (PL)

The service rows come from T-PL. Commands run from Theorem's `rustyredcore_THG` as
`cargo test --offline --locked ...`, in the pooled target slot-1, over RedCore memory stores.

- **Rerun for this ledger at `50ef07de97`:** `-p theorem-pattern-language`, 4 lib and 19
  integration tests passed, 0 failed. `-p reconstruction-engine --lib --test it`, 21 and 16 passed,
  0 failed. The 16 are 5 for UI design and 11 in the existing files: generic domains (concept,
  mechanism, refusal) 3, creature determinism 3, procedural facts 4, SceneOS wiring 1.
- **The lane's own run, not rerun:** `-p api --lib pattern_language` at `6a048f485a`, 5 passed.
  The `pattern-language` skill pack's tests in `theorem-harness-runtime`, 8 passed. The registry
  tests, 10 passed. These are marked "(lane's run)" below.

The Lab rows come from P-PL, from `apps/platinum-desktop` as in the Design Lab section.

| Test | Req | Rev | Command | Oracle | Result / artifact | Status | Limitations |
| --- | --- | --- | --- | --- | --- | --- | --- |
| PL-AT-01 (native door) | PL-001 | T-PL | `-p api --lib pattern_language` | in-process service | `pattern_language` is in the agent registry with its schema. An authorized session inspects, imports and infers through `call_tool_native`, the function the HTTP route calls. Scopes map to operation permissions, and refusals come back in band. Activation needs the deployment's verifier and a valid user signature. | pass | Lane's run, 5 passed. `call_tool_native` in process; not the HTTP route. |
| PL-AT-01 (Lab client) | PL-001 | P-PL | `cargo test --locked -p platinum-theorem --lib pattern_language`; `cargo test --locked -p platinum-desktop --test ui design_lab_says_why_pattern_language_cannot_answer` | unit/property, mounted native | The Lab's client sends the service's request to `POST /api/environment/v1/tools/pattern_language/call` and decodes `{operation, result, receipt}` from the route's envelope. It names the service's error and remedy, rejects an answer for another operation, and reports a result over the inline budget by its fetch handle. Mounted: with no Theorem environment connected, "Ask Pattern Language" says why and stages nothing. | pass | 5 passed. The client's envelope decoding is tested against fixtures written to the shapes in `api/src/native_invoke.rs` and the api's result budget, not against a live response. |
| PL-AT-01 (HTTP) | PL-001 | T-HOST, P-LIVE | (a) the step 5 witness, driven over `POST /api/environment/v1/tools/:name/call`, transcript outside the repository (credentials redacted); (b) `cargo test --offline --locked -p platinum-theorem --test live_pattern_language -- --ignored --nocapture`; (c) `cargo test --offline --locked -p platinum-desktop --test ui pl_at_01_live -- --ignored --nocapture`; (b) and (c) with `PLATINUM_PL_LIVE_URL`, `PLATINUM_PL_LIVE_TOKEN_FILE`, `PLATINUM_PL_LIVE_CAPTURE` (T's committed `theoremweb-voice-composer-agent.png`, 1440 × 900) and `PLATINUM_PL_LIVE_SELECTION=409,784,862,105` | live registry/owner; mounted native over HTTP | One real `rustyred-thg-server` binary (dev profile, T-HOST's source) on loopback, with embedded RedCore in a throwaway data directory and test API tokens and session keys minted for the run. (a) The step 5 witness: inspect, `import_evidence` with the recorded selection, `infer`, `publish` and the activation steps in PL-AT-09 (HTTP); every expectation held. (b) Platinum's own client, which crops on this Mac: it sent 862 × 105 px (8202 bytes) of 1440 × 900. `scope_state` read the workbench's selection. `import_evidence` answered already present with 0 writes, because the witness had imported the same pixels. `infer` returned run `recon:ui-design:run:sha256:ac5db86b…` and program `dl1-sha256:b983c061…`, with 8 estimates and 3 alternatives. `publish` read back the same program and `program_id` under the revision's name. Finished in 14.47 s. (c) The mounted Lab. The controller bootstrapped a connection to the server as "Live Theorem", and the Lab named it as the destination. A drag on the thumbnail selected `{409, 784, 863 × 105}` of 1440 × 900. That is one pixel wider than asked, because the drag goes through the thumbnail's scale; the test allows the width / 100 rounded up, at least 8 px. "Ask Pattern Language" sent 8207 bytes, stored as evidence `dl1-sha256:63161008…`, and inferred run `…e924bc85…`, program `dl1-sha256:e4958349…`, with 3 alternatives. The Lab painted "Sent the selection" and shows the inferred program. "Read shared design" then read the workbench scope's selection: program `dl1-sha256:b983c061…` from receipt `dl1-sha256:8a5ccb5f…`, the activation that (b) made. Finished in 139.90 s. An earlier run of (c) passed every assertion and then failed at teardown: the deterministic test scheduler recorded a UI task woken from the `platinum-io` thread as non-determinism. The cause was the Lab's, not the test's: it awaited the IO runtime's task directly. At P-IO the Lab waits for Theorem's answers the way the controller waits for its own calls (the IO task sends the answer over a channel that a UI timer polls), and (c) passed again without the scheduler's `allow_parking` allowance, finished in 137.32 s, with the same evidence, run, program and shared receipt ids. Without the server, (b) and (c) stay ignored: `--test ui` passed 69 with 2 ignored, `platinum-theorem` passed all of its tests, and clippy with `-D warnings` on both packages' targets reported nothing. | pass | Each live test ran once, against one loopback server with throwaway data. No production deployment's keys, tokens or verifier were exercised. The step 5 delegate built the binary from `690d128fdd` plus the working-tree changes it then committed as `ca2e45e2e2` and `2f08af47f2`. The ledger records that build; it was not rebuilt from the commits. The live tests are ignored by default and need the environment above, so nothing reruns them automatically. |
| PL-AT-02 | PL-002 | T-PL | `-p theorem-pattern-language --test it evidence` | in-process service | 5 passed. A capture import records its content hash, provenance and observation metadata, and keeps only the selection. Instructions embedded in a source fact stay inert data. Cross-scope references are refused before any read. A missing reference refuses the whole inference before any evidence is used. Unknown fields and operations are refused. | pass | Fixture captures. "Authorized" is a session permission in the memory store, not a real identity provider. |
| PL-AT-03 | PL-003 | T-PL | `-p reconstruction-engine --lib --test it` | in-process service, filesystem | `ui_design_runs_the_real_pipeline_and_reopens_its_receipts`: a UI design run goes through the real executor and persistence. The run is reopened, and its design manifest and its evidence, prior and merge receipts are read back. The projection is deterministic. With no evidence the prior is used and the ambiguity is reported. Material-only evidence still reports motion as unidentifiable. The material inference supersedes the shape fit's material claim. The 11 existing integration tests pass. | pass | The old scene-atoms projection was not checked byte for byte, because no golden output was captured before the change. The existing domains are held only by their own tests. |
| PL-AT-04 | PL-004, PL-005 | T-PL | `-p theorem-pattern-language --test it inference::pl_at_04` | in-process service | A known synthetic program is rendered, imported and inferred. Identifiable parameters come back within the frozen tolerances. A size, backing scale and scheme never shown to the fitter are rendered from the inferred program by the forward renderer and compared with the reference, by features and by pixel diff. Unidentifiable variables are logged, not invented. | pass | Synthetic program. The forward renderer is the design language's CPU rasterizer, not the Metal renderer. |
| PL-AT-05 | PL-004 | T-PL, P-PL | T: `... material::pl_at_05` (2 tests).<br>P: `cargo test --locked -p platinum-core --lib design_infer`; `cargo test --locked -p platinum-desktop --test ui design_lab_understand_keeps_the_materials_one_capture_allows` | in-process service, unit/property, mounted native | T: one frame keeps the plausible materials and names the distinguishing observation. A registered grid frame narrows the material to frost at opacity 0.70, within 0.10, and the saved run names that frame. An authorized stylesheet fact narrows it with source provenance. Nothing claims motion or hidden state. The first run failed 2 of 19: one capture carried both `pigment (observed)` and the material inference's estimate. Fixed in `cc4f32a051`.<br>P: the Lab's Understand mode runs the material inference as well. A flat composer capture keeps pigment and frost as alternatives, each a recipe that resolves. The capture has one material estimate, marked unidentifiable, and asks for a high-frequency backdrop as the next evidence. Choosing frost stages a candidate whose composer material is frost. | pass | Narrowing is tested with a second registered still frame and a stylesheet fact. No video is decoded, so the video half is not run. The Lab narrows only through the service; on its own it shows the alternatives one frame allows.<br>M7 (the Lab returned the shape inference alone) failed both core tests, and the mounted test with `material: pigment, origin: Observed`. |
| Apply a result to its role (closeout step 6) | DL-011, PL-004 | P-COMPOSE | `cargo test --locked -p platinum-core --lib design_editor` (3 composition tests); `cargo test --locked -p platinum-desktop --test ui design_lab_applies_a_capture_to_its_role_and_replaces_only_on_request` | unit/property, mounted native | An inferred result is built on its own prior: a palette, light and global pins fitted to the capture. Each result card now says what applying it to the captured role changes, before anything is applied ("Shape: Continuous rect, radius 13.75 px, smoothing 0.4 → Rounded rect, radius 14 px", role colors, the roles that inherit the change), and offers two commands. Apply composes the role's nodes and role pins onto the design as one undo step: in the mounted test the palette, the light and the global pins are unchanged, only the composer and the input (which draws its material from the composer) resolve differently, and the composer's shape is the result's. One Undo restores the design exactly. Replace design is a separate command and installs the result as it is. Core tests: composing a composer capture changes exactly the composer and input; a later popover capture with the same node ids leaves the composer alone; recomposing a role reuses its node and drops a parameter the new capture leaves out; a one-scheme pin keeps the other scheme; a result that sets nothing on the role is refused. M17 to M21 fail them. Suites after the change: `platinum-core` 67 lib and 5 `design_store` passed; `--test ui` 65 passed, 1 ignored; clippy on `platinum-core` and `platinum-desktop` with `--tests` reported no warnings. Screenshot `15b-design-lab-understand-capture-dark.png` (written by `--test screenshots`, not committed) shows a card's diff and its two commands. | pass | Local composition through the design language's edits, not the service's `compose`, which composes patterns (since done: PL-AT-07 (through the Lab)). Inputs the design already has, such as the light, stay the design's own, so a capture's lighting does not come over. A role node shared with other roles is not edited; the role gets its own. The notice is checked through `notice_text`, because the kit's alert does not register its text with the test observer. |
| Visual alternatives (closeout step 6) | DL-011, PL-004, PL-006 | P-ALT | `cargo test --offline --locked -p platinum-desktop --test ui step_6_result_cards_draw_the_role_now_and_after_each_command`; `PLATINUM_SCREENSHOT_DIR=… cargo test --offline --locked -p platinum-desktop --test screenshots` (shot 15b) | mounted native; Metal screenshot | Every result card draws three small pictures of the captured role, in the local candidates, the material alternatives and the service's program and alternatives alike. "Now" shows the design as it is. "After Apply" appears only when applying changes the role. "After Replace" shows the whole result. Each picture is 64 × 32 on a pad of its own design's ground, painted by the same role surface as the stage, glass included. Each is an image whose description has the form "<caption>: the <role>. <material in words>; <radius> px corners." (or "square corners"). Each picture is resolved from the recipe the editor would hold after the command, under the Lab's conditions. A result that would not resolve shows "Not drawable", and its description gives the reason. The resolved previews are cached per card and cleared whenever the design or the conditions change. The cache entry also stores the result, so a new capture redraws its cards even when the design has not changed, and a moving backdrop, which renders every frame, does not resolve them again. The mounted test infers from the flat composer capture. It checks each picture's role (image), size (78 × 46 with the pad and border), place inside its card, and description. It checks that the frost alternative's "After Apply" names frost, with a positive control that the composer is not frost now. Then it reads what the card drew through `drawn_preview`, with positive controls that "After Apply" is neither the current design nor the whole result. Apply is followed by an exact comparison: the Lab's resolved design equals the design "After Apply" drew, "Now" says what "After Apply" said, the card draws no "After Apply", and it says "The composer already looks like this." Replace gets the same exact comparison. A second capture in another palette, with the design unchanged, is then drawn from the new result: Replace yields exactly the design its "After Replace" drew, with a positive control that the result differs from the design. M43 to M46 each fail the test (below). Shot 15b (dark, 1440 × 900) now scrolls until the first card's commands are fully in view. It shows the three pictures with their captions, the change line ("Shape: Continuous rect, radius 14 px, smoothing 0.6 → Continuous rect, radius 13.75 px, smoothing 0.4") and both commands. It was opened and looked at after capture. Suites: `platinum-desktop` 20 lib and `--test ui` 70 passed, 2 ignored; `platinum-core` 73 lib and 8 `design_store`; clippy with `-D warnings` on the three packages' targets reported nothing. | pass | The pictures are small, and a change as slight as this capture's corner (14 to 13.75 px) is not visible at 64 × 32. The change lines carry that difference. The kit's test observer gives role, label and bounds, not paint, so the mounted test establishes which design each picture is drawn from, not its pixels; the screenshot is the visual check, and it was viewed for the dark scheme only. Propose and activate from the Lab remain unbuilt; compose through the service has since been built (PL-AT-07 (through the Lab)). |
| Theorem answers reach the UI thread (closeout step 7) | PL-001, DL-011 | P-IO | `cargo test --offline --locked -p platinum-desktop --test ui step_6_the_lab_names_its_destination_and_drops_a_stale_answer` | mounted native, local stand-in | At P-ALT the whole `--test ui` run failed 2 of 70 once (`step_3_the_lab_previews_and_applies_the_workbench_scopes_design` and the destination test), each at teardown with the scheduler's "Detected activity on thread Some(\"platinum-io\") … Your test is not deterministic"; run alone, both passed 3 of 3, and the next whole run passed 70. The Lab awaited the IO runtime's task directly, so an answer that arrived after the UI task began waiting woke it from the IO thread. The local stand-in's native tool door now honors its `global_delay_ms` fault, and the destination test sets 150 ms, so every answer arrives while the Lab waits. With P-ALT's `design_lab.rs` the test failed 2 of 2 with that message; with P-IO's it passes. The Lab's ask and shared-design read now wait as the controller does: the IO task sends its answer over a channel that a UI timer polls every 16 ms. | pass | The mounted live test (PL-AT-01 (HTTP), (c)) no longer needs `allow_parking`. |
| Shared design, desired against effective (closeout step 3) | PL-008, PL-009, DL-011 | P-SHARED | `cargo test --locked -p platinum-core --test design_store step_3` (3 tests); `cargo test --locked -p platinum-desktop --test ui step_3_the_lab_previews_and_applies_the_workbench_scopes_design` | unit/property, mounted native over the local server's native tool route | The appearance store stays the only owner of what the workbench paints. The Lab's "Check Theorem" reads the workbench scope's selection and its revision's program through `POST /api/environment/v1/tools/pattern_language/call` (`scope_state`, then `revision_program`), from the local Theorem server the controller connected. The program id is the selection's, never recomputed from the fetched revision. The Lab then shows the approver, the program it wants, what this Mac paints, an Applied or Not applied tag, and each role this host draws differently ("Composer: glass is drawn as frost here." on a host without the backdrop capability). Preview stages the design on the workbench and commits nothing. Apply commits it through `apply_authorized` with the base seen when Theorem was read, then reads storage back: the mounted test asserts the receipt's Service authority (scope, service receipt, approver), `readback.persisted`, `read_back_as_written`, the committed revision as the active one, and the painted "Storage reads back what was written." A selection that names a program other than its revision's is refused with that reason before anything is staged, and no Apply is offered. A design activated here after the read is not replaced: Apply is refused as stale and the local design stays active. Store tests: preview then commit with a readback from disk; a different program, a missing approver and a stale base change nothing; the projection follows the host. Suites at the Lab commit: `platinum-core` 67 lib and 8 `design_store`; `platinum-desktop` 20 lib and `--test ui` 66 passed, 1 ignored; `platinum-theorem` 26 lib; clippy on the three packages with `--tests` reported no warnings. | pass | The selection is seeded into the local server's Pattern Language stand-in (`seed_shared_design`), not produced by the service's own approval and activation. Since then, the service's activation over HTTP has run on a server with keys configured (PL-AT-09 (HTTP)), and the mounted live Lab test read that activation back with "Read shared design". The service is read only when a person presses "Check Theorem"; nothing polls or pushes a new selection. Apply writes this Mac's appearance only and never calls the service's `activate`. The Lab's lines and tags are read through the kit's test observer (`test_text`), so the test checks what was registered for paint, not pixels. |
| Crop before transfer (closeout step 6) | PL-002, DL-011 | P-CROP | `cargo test --locked -p platinum-core --lib design_capture` (6 tests); `cargo test --locked -p platinum-desktop --test ui step_6_the_lab_sends_only_the_selection_and_keeps_its_evidence` | unit/property, mounted native, local stand-in | A capture is checked before it is decoded. The file's length is read from its metadata and checked against the largest PNG the service accepts once base64-encoded (18,874,368 bytes), and the read is capped at that limit plus one byte. The PNG header alone gives the dimensions, checked against the design language's pixel limit. The mounted test feeds the Lab an unreadable sparse file one byte over the limit (refused by size, so it was never opened), a 5000 × 5000 header with no image data (refused by dimensions), and bytes that are not a PNG. Each is refused with its reason and leaves no capture. A 200 × 100 capture then shows as a thumbnail with "Whole image, 200 × 100 px. Drag across it to analyze and send only part of it." Dragging across its right half selects `{x 100, y 0, 100 × 100}`, outlined on the thumbnail. Local analysis reruns on the selection alone and says the selection has no surface distinct from its ground, where the whole image had one. "Ask Pattern Language" crops on this Mac and sends only the selection, re-encoded with no metadata chunks. The stand-in received one import: a 100 × 100 PNG whose every pixel is the ground color, titled "surface.png (selection 100×100 at 100,0 of 200×100)", with no service-side selection. The Lab records what it sent (the rectangle, the source size, the source's and the upload's content ids, the byte count) and paints "Sent the selection, 100 × 100 px of 200 × 100 (… bytes, pixels only). Theorem stored it as evidence evidence-1." The stand-in refuses `infer`; the import receipt and the evidence id stay on screen beside the refusal, with "The evidence stays in Theorem; asking again uses it." "Whole image" restores the whole selection, clears the service result and reruns the local analysis, which matches the first. Core tests: size refusal, dimension refusal from a header-only PNG (whose full decode fails, the positive control that the probe reads only the header), crops that keep exactly the selected pixels, a selection outside the image refused, and a selection rectangle spanning two points in either order, clamped to the image. M29 to M34 each fail the mounted test (below). Suites after the change (`--offline --locked`): `platinum-core` 73 lib and 8 `design_store`; `platinum-theorem` 26 lib and 29 `owner_contract`; `platinum-desktop` 20 lib, `--test ui` 67 passed, 1 ignored. Clippy on the three packages with `--tests` first warned on this change's test code (`chunks_exact_to_as_chunks` twice, `cloned_ref_to_slice_refs` once); after those were fixed it reported no warnings, and the core capture tests and the mounted step 6 test passed again. | pass | Against `platinum-theorem`'s local stand-in, which records the import and scripts its receipt; not a running Theorem server. PL-AT-01 (HTTP) has since run, with this crop, against a real server. The selection is made with the pointer only. "Whole image" is a keyboard-reachable button, but there is no keyboard way to choose a partial selection. The upload limit is the service's base64 cap as written in `theorem-pattern-language/src/evidence.rs` at T-PL, copied as a constant, not read from the service. Not yet done from this step (at P-CROP): fetching a spilled result (now the "Answers stored behind a fetch handle" row), visual alternatives, compose (PL-AT-07) and propose/activate; all but propose/activate are now done. The destination and stale answers are the next row. |
| Destination and stale answers (closeout step 6) | PL-001, PL-002, PL-008 | P-DEST | `cargo test --locked -p platinum-desktop --test ui step_6_the_lab_names_its_destination_and_drops_a_stale_answer` | mounted native, local stand-in | The destination is the active Theorem environment, its server and its connection generation, the counter the controller already uses to drop stale stream updates (a newer connect attempt or a revoked session moves it). The Lab says where each kind of work goes before anything is sent: local analysis carries a "This Mac" tag and "Analyzed here. Nothing was sent."; the Pattern Language section carries the environment's name and "Shared: sends the selected pixels to "Local Theorem", where Pattern Language stores them as evidence ...", or "Not connected" when there is none. No confirmation prompt is added. The sent note names where the pixels went, and a shared design names the environment it was read from. In the mounted test two environments are connected to the stand-in. Switching the active environment while Pattern Language answers: the answer is not used, and the Lab says "Pattern Language answered from "Local Theorem", but the Lab now sends to "Other Theorem", so the answer is not used. The selection stays there as evidence evidence-1. Ask again to use the current environment." The stand-in did receive that import. The destination line then names "Other Theorem". Asked again with nothing changing, the answer is used and names its destination. Connecting the same environment again while it answers is refused the same way (""Other Theorem" has been connected again since"). A shared-design read is refused when the environment switches during it. A design read from one environment and then previewed or applied after a switch is refused with "Check again before using it.": no candidate is staged and the active design stays the built-in theme. Back on the environment it was read from, the same apply succeeds and the active design is the receipt's revision (positive control). M35 to M39 fail it (below). Suites after the change (`--offline --locked`): `platinum-core` 73 lib and 8 `design_store`; `platinum-theorem` 26 lib and 29 `owner_contract`; `platinum-desktop` 20 lib, `--test ui` 68 passed, 1 ignored; clippy on the three packages with `--tests` reported no warnings. | pass | Against `platinum-theorem`'s local stand-in, with both environments on one server; not two live Theorem servers. A synchronous `connect_environment` replaces an environment's client without moving the generation, so reconnecting to the same server that way is not a new destination. Reconnecting to another server is, because the destination includes the server address. The refused answer's evidence is named in the refusal but not kept as a `ServiceRun`, so its receipt is not shown. |
| Answers stored behind a fetch handle (closeout step 6) | PL-001, PL-002 | P-SPILL | `cargo test --locked -p platinum-theorem --test owner_contract pattern_language_spill` (4 tests); `cargo test --locked -p platinum-desktop --test ui step_6_the_lab_reads_back_a_shared_design_too_large_to_return_inline` | client against the local stand-in, mounted native | Over the tool's inline budget (4 MiB for `pattern_language` at T-PL), Theorem's api stores the answer and returns a truncation notice in its place: `fetch_handle`, `original_bytes` and, from its blob store, `spill_digest` (BLAKE3 of the stored bytes). The native door at T-PL sets `artifact` on no path the Lab uses; only the Theorem CLI's local invoke does. The client now reads a notice's answer back through the registered `tool_result_fetch` tool, in pages of up to 1 MiB, following `next_offset` until it is absent, and uses the result only if every page names the same handle and the offset asked for, every page reports the notice's length, the pages add up to that length, the BLAKE3 digest matches when one was stamped, and the bytes are the service's `{operation, result, receipt}` JSON. A page that returns no bytes (one smaller than the character at its offset) stops the read instead of asking again forever. An answer over 64 MiB is not fetched and stays `Spilled`, as does an artifact URI, which this client has no route to read. The stand-in stores answers over a set budget the way the api's blob store does (compact JSON behind a `tool-blob:` handle, digest correct, wrong or absent) and cuts pages on character boundaries as the api's `floor_char_boundary` does. Client tests: an answer within the budget is decoded with no fetch (control); a stored `generate` answer whose recipe name has multi-byte characters comes back equal to the seeded recipe at page sizes 4, 7, 97 and 1 MiB, with and without a digest, in more than one page except at 1 MiB; a 1-byte page is refused with "returned no bytes at offset ..." and that offset was asked for once; a wrong digest is refused with "tool-blob:1 has digest ...". Mounted: with a 256-byte budget and 97-byte pages, both the scope read and the revision's program are stored; the Lab reads both back, each from offset 0 in increasing offsets over more than one page, and shows the shared design with the seeded recipe and receipt. With a wrong digest, the read is refused and the refusal is painted. M40 to M42 fail both (above). Suites after the change (`--offline --locked`): `platinum-core` 73 lib and 8 `design_store`; `platinum-theorem` 26 lib and 33 `owner_contract`; `platinum-desktop` 20 lib, `--test ui` 69 passed, 1 ignored; clippy on the three packages with `--tests` reported no warnings. Adds `blake3` 1.8.9 (and `constant_time_eq` 0.6.2), resolved offline. | pass | Against the stand-in; not a running Theorem server. The stand-in's notice and page shapes are transcribed from `tool_result_fetch_payload_inner` and the result budget in Theorem's `crates/api/src/lib.rs` at T-PL. No test covers the 64 MiB limit, the per-page handle, offset and length checks (the stand-in never gets them wrong), or Theorem refusing a fetch handle. A blob handle is readable only under the agent scope that stored it. At T-PL the product tool route (`theorem_tools.rs` `context`) builds its request from the token's scopes and principal only, and only agent-stream jobs set an agent scope (`theorem_agent_stream.rs`), so the Lab's spill and its fetch both carry none. That was read from source, not exercised. |
| Native envelope schema (closeout step 6) | PL-001 | P-SCHEMA | `cargo test --locked -p platinum-theorem --test owner_contract pattern_language_spill::an_envelope_under_another_schema_is_refused` | client against the local stand-in | Theorem's native door labels every envelope `theorem.native.invoke/v1` (`NATIVE_INVOKE_SCHEMA` in `crates/api/src/native_invoke.rs`) and names a new string when a field changes meaning. Platinum's client did not read the field, and its local stand-in and unit fixture wrote `theorem.native-invoke/1`, a string Theorem never sends. The client now refuses an envelope under any other schema with `UnsupportedNativeSchema`, naming both strings, and the stand-in and fixture write the shared constant. Failing before: with the stand-in labelling its answers `theorem.native.invoke/v2`, the client decoded the program and returned `Ok`. With the check and the stand-in's old string, the four spill tests failed, so every stand-in test now runs through the check. The real string was confirmed in the step 5 live transcript, where all 21 envelopes carry it. Suites after the change (`--offline --locked`): `platinum-core` 73 lib and 8 `design_store`; `platinum-theorem` 26 lib and 34 `owner_contract`; `platinum-desktop` 20 lib, `--test ui` 69 passed, 1 ignored; clippy on the three packages with `--tests` reported no warnings. | pass | A server on a later contract is refused outright; nothing reads a `v2` envelope. |
| PL-AT-06 | PL-004, PL-005, PL-007 | T-PL | `... inference::pl_at_06`; `PL_AT_06_REPORT=<path>` keeps the report | in-process service | The reference is a recorded TheoremWeb voice-composer capture, checked byte for byte against its provenance record and fitted with the frozen defaults, untuned. The report gives the feature residuals and the ambiguities. Report sha256 `18be11aa97971698f419cdbb40d2e3eb64ba746572f7cffdbf4a4f42a427e0a2` (lane's run). | pass | One reference, from a first-party surface. Reported as ambiguity: border-only surfaces cannot be represented, material classification leans toward gradient on real captures, and four corner families can tie. The report is a scratch file and is not checked in. |
| PL-AT-07 (service) | PL-006 | T-PL | `... composition::pl_at_07` | in-process service | Related-corners and raised-functional-surface are composed into a new pattern, then saved, generated and reused at another aspect and density without a rebuild. The sequence and the parameter lineage are recorded. | pass | In process. |
| PL-AT-07 (through the Lab) | PL-006 | P-PL07, P-SHORTID, T-HOST, P-LIVE | `cargo test --locked -p platinum-desktop --test ui pl_at_07_the_lab_composes_patterns_in_theorem_and_reuses_them`; live, with `PLATINUM_PL_LIVE_URL` and `PLATINUM_PL_LIVE_TOKEN_FILE` set: `cargo test --locked -p platinum-theorem --test live_pattern_language -- --ignored` ((b) of PL-AT-01 (HTTP), which now composes) and `cargo test --locked -p platinum-desktop --test ui pl_at_07_live_the_lab_composes_in_a_running_theorem -- --ignored` | mounted native against the local stand-in; client and mounted Lab against a live loopback server | Platinum's client gets a typed `compose`. Each part is a `PatternRef`: a starter by id, or an inline pattern. The local stand-in answers it the way the service does. It checks the id as a segment, at least two parts, a name and a context. It resolves starters from the vendored library, calls `Pattern::compose`, and writes a node and a head. In the Lab, each pattern row has a "+" that adds it to a new pattern. The parts are listed in order, each with a remove button. A name field and "Compose in Theorem" send them, with the same destination and stale-answer rules as the other service calls ("Saves to "Local Theorem"."). The mounted test first checks that one part composes nothing, from the button or from Enter (a direct call), and that adding a part twice is ignored. Two parts send exactly `{"operation":"compose","id":"calm-rows-and-composer","name":…,"context":…,"parts":[{"kind":"starter","id":"related-corners"},{"kind":"starter","id":"raised-functional-surface"}]}`. The answer equals the local `Pattern::compose` of the two starters: its content id, `depends_on` in order with each part's version, and 8 namespaced parameters. Composing leaves the recipe unchanged. The card paints the name; "Saved in "Local Theorem" as …"; the construction ("Apply in order: Related corners, then Raised functional surface."); the versioned parts; the parameters, one per line; and how the one program resolves at rows 28, 32 and 36 px high (Compact, Standard, Comfortable), a 64 × 24 control and a 48 × 48 tile. The drawn corners equal the patterns' formulas. Toolbar, Row, Terminal host and Browser host get 7, 8, 9, 6 and 10 px (the shorter side × 0.25, capped at 10). Composer gets 14 px at every size, and Input 8 px (14 less the 6 px inset). Apply makes it the recipe's last applied pattern, with its content id. The resolved program id equals both the card's and that of an apply done by hand, and after Apply the card shows the same sizes (the pattern is not applied twice). Undo restores the recipe. If the environment switches while the stand-in answers (a 150 ms delay), the answer is not used: "Theorem composed the pattern in "Local Theorem", but the Lab now sends to "Other Theorem", so it is not used. It stays saved there as calm-pair@…. Compose again to save it in the current environment." Composing again saves it in "Other Theorem" with the same content id. Live, once each, against a loopback Theorem at T-HOST with a throwaway data directory: Platinum's client composed both starters to `…pattern:platinum-live-1796775421438@dl1-sha256:b0b30451…`, equal to the local composition. It depended on related-corners `dl1-sha256:10053ada…` then raised-functional-surface `dl1-sha256:a8534d1b…`, had 8 parameters, and its receipt wrote both the node and the head (13.96 s, with the rest of (b)). The mounted Lab, against the same server, saved `…pattern:lab-live-pair-1796775454194@dl1-sha256:3e67ee23…` in "Live Theorem" and applied it as program `dl1-sha256:a415e326…` (1.99 s). Building the card showed that the Lab's short ids were the first 12 characters of a `dl1-sha256:` id. Every revision, program, receipt and content id the Lab named read "dl1-sha256:" and one digit, and its revision rows took their element ids from that. Settings cut the same ids to 10 characters and showed "(revision dl1-sha256)". Both now use `short_id`, which drops everything through `sha256:` (P-SHORTID). `design_revisions_are_named_by_their_digest_in_the_lab_and_settings` failed before the fix with Settings painting "Short ids (revision dl1-sha256)". With the old `short_id` restored (M55), the Lab named no revision row by its digest (left 0). That commit's tree passed `platinum-desktop` 20 lib and `--test ui` 71 with 2 ignored, run on its own. M47 to M55 each fail (below). Suites after the change (`--offline --locked`): `platinum-core` 73 lib and 8 `design_store`; `platinum-theorem` 26 lib and 34 `owner_contract`, 1 ignored (live); `platinum-desktop` 20 lib, `--test ui` 72 passed, 3 ignored (the Pass 4 smoke test and the two live Lab tests), and doctests. In the two later full runs on the same tree, the known SCM race (`multi_repo_git_selected_hunk_commit_and_stale_head_refusal`, "Found and not fixed") failed with its `index.lock` error at a load average near 30, with 71 passed; it passed 3 of 3 runs alone. Clippy on the three packages with `--tests` reported no warnings. | pass | The mounted test runs against the stand-in. The live runs went once each, on loopback, with throwaway data. Parts cannot be reordered except by removing and adding them again. The composed pattern is not added to the Lab's pattern list: it can be applied from its card until the next composition, and stays saved in Theorem. In the test's 1440 × 1800 window the card sits below the fold of the library panel, so the test scrolls the panel to reach Apply. The reuse lines are the Lab's own resolution at each size. The workbench resolves in the default context (capabilities and reduced transparency only), so a density setting does not yet reach it (Known gaps). The live runs show what the service saved, not a person composing through the Lab. |
| PL-AT-08 and PL-AT-09 (through the Lab, mounted) | PL-007, PL-008, PL-009 | P-LIFE, P-SEND, P-CMP | `cargo test --locked -p platinum-desktop --test ui pl_at_09_the_lab_checks_compares_previews_and_publishes_without_activating`; client lifecycle: `cargo test --locked -p platinum-theorem --test owner_contract pattern_language_lifecycle` | mounted native against the local stand-in | Platinum's client gains `validate`, `compare`, `preview` and `cancel_preview` (P-LIFE). The local stand-in answers `publish`, `propose_activation`, `preview`, `cancel_preview` and `read_receipt` in the service's refusal order and codes (`stale_base`, `approval_expired`, `approval_replayed`, `not_active`, `preview_closed`, `invalid_program`). It does not compute `validate` or `compare`, so tests supply those answers. In the Lab, "Send to Theorem" in the library has Check, Compare, Stage preview and Close (the specimen unless "Whole workbench" is checked), and Publish. The shared design's card can read its activation receipt. Every answer keeps its destination and program, is not shown if the Lab now sends elsewhere (it says what stays there), and is marked when the draft has changed since. The mounted test, against the stand-in: Check sends exactly `{"operation":"validate","target":{"kind":"inline","recipe":…}}` and paints each kind's counts and each failed claim ("Failed: contrast (accent): 2.9:1 on ground"), with no aggregate. Compare sends `a` = the workbench revision the person read (`rev-1`) and `b` = the draft, and paints the parameter, color and pixel lines. An answer without features paints the pixel line and "Features not measured for a: …", and no feature line. Stage preview sends no `workbench` key unless asked, against the read base, and the Lab paints "It selects nothing." While one preview is open, neither the disabled button nor a direct `stage_preview` call sends a second. Close gives `Cancelled`. With "Whole workbench" checked, the request carries `workbench: true`. After Theorem moves to rev-2, a preview against the read rev-1 is refused: "preview was refused (stale_base): scope "workbench" is at rev-2 but the call expected rev-1". Reading again stages against rev-2. After an environment switch the open preview is not closed from the other environment (the notice names it); it closes after switching back. Read receipt reports receipt-2 as current. Publish stores an inactive revision of the draft's program and paints "It is not active. Activating it is not available from the Lab yet." A publish answer that arrives after an environment switch is not shown and names the revision kept there. At the end, Theorem's selection and this Mac's active design are unchanged, and no `propose_activation` or `activate` request was sent. M56 to M67 each fail (below). | pass | The mounted test's `validate` and `compare` answers are supplied, so it proves the Lab's requests, decoding and display, not the service's checks; the live client row covers the service. Propose and activate stay out of the Lab (PL-AT-09 (activation through the Lab)). The Lab's lines are read through the kit's test observer, not pixels. |
| PL-AT-08 and PL-AT-09 (client, live) | PL-007, PL-008, PL-009 | P-SEND, T-HOST, T-FMT | With `PLATINUM_PL_LIVE_URL` and `PLATINUM_PL_LIVE_TOKEN_FILE`: `cargo test --locked -p platinum-theorem --test live_pattern_language pl_at_08_09 -- --ignored` | client against a live loopback server | Live, client, against T-HOST's witness binary on loopback with throwaway data (16.47 s): `validate` of Calm with accent #2e8b57 returned per-kind counts equal to its claims (structural 2 passed, 10 unsupported; mathematical 12 passed; accessibility 5 passed, 2 pending; rendered 1 passed, 2 unsupported; interaction 1 pending; performance 1 unsupported) and no aggregate. `compare(Calm, draft)` named the accent parameter and 18 color changes, with 0.000 of pixels over threshold 6: the reference raster paints only the roles' materials, and the accent did not move them past the threshold. `compare(draft, draft)` was the same program. A preview against a made-up base was `stale_base`. Against the real base `dl1-sha256:abd8898b…` it opened on the specimen (`dl1-sha256:7ebb1748…`), validated as the draft's program, closed as `Cancelled`, closed again with no writes, and refused validation as `preview_closed`. The selection did not move. | pass | First run against T-HOST's binary, before T-CMP. Re-run on 2026-12-08 against the witness binary rebuilt at T-FMT (which includes T-CMP), on the same throwaway data: passed in 20.17 s with the same per-kind counts, the accent and 18 color changes, 0.000 of pixels over 6, and a preview staged against `dl1-sha256:abd8898b…` and closed. |
| PL-AT-08 and PL-AT-09 (through the Lab, live) | PL-007, PL-008, PL-009 | P-SEND, P-CMP, T-FMT | With the same variables: `cargo test --locked -p platinum-desktop --test ui pl_at_09_live -- --ignored` | mounted native against a live loopback server | First run (before T-CMP): the Lab read the shared design and Theorem checked the draft, then compare was refused: "compare was refused (invalid_program): feature comparison: node `evidence` parameter `surface`: no surface distinct from the ground was found". The workbench's revision is the one inferred from the voice-composer capture, and its reference render has no surface the feature measure finds. Re-run on 2026-12-08 against the witness binary rebuilt at T-FMT (which includes T-CMP), on loopback with the same throwaway data, from P at P-WINDOW: the mounted Lab read the shared design (revision `dl1-sha256:abd8898b…`, receipt `dl1-sha256:8a5ccb5f…`), and Theorem checked the draft (36 claims). Compare answered with 6 parameter changes, the accent among them, and the Lab painted "Compared with revision …" and "Rendered by …". A preview staged against that revision opened selecting nothing and closed as `Cancelled`. The draft was published inactive (`dl1-sha256:d6826a5a…`, not already present), and the shared receipt read back. Afterwards the workbench's revision and receipt and the app's active design were unchanged. In the same session `pl_at_07_live` composed and applied a pattern, and `pl_at_01_live` (with the capture and selection of PL-AT-01 (HTTP); the drag selected 863 × 105 px) inferred and read the shared design: 3 of 3 live Lab tests passed. | pass | The test neither prints nor asserts whether `features` came back absent with a limitation, so the run shows that compare no longer refuses on this revision, not which of its parts were measured. Activation through the Lab is still not built (the next rows). |
| PL-AT-08 (unmeasured features) | PL-008 | T-CMP, P-CMP | `cargo test --locked -p theorem-pattern-language --test it compare_reports` | in-process service | When the reference render has no surface the feature measure finds, `compare` used to discard the parameter, color and pixel differences it had computed and refuse the call (the live Lab row). T-CMP returns them, with `features` absent and the reason in `limitations`. Its test failed before the change with the same refusal and passes after (4 lib + 29 integration). P-CMP takes such an answer in the client and the Lab (the mounted row). | pass | In-process. A server built at T-FMT (which includes T-CMP) has since answered the live Lab's compare (PL-AT-08 and PL-AT-09 (through the Lab, live)). |
| PL-AT-08 | PL-007 | T-PL | `... validation::pl_at_08` (7 tests) | in-process service | Low contrast, missing focus (in the palette and in the consumer stylesheet), a surface over the editor, and a square editor inside a rounded composer are each found at the consumer they belong to. Unavailable checks return pending or unsupported, never passed. The Calm control has no failed claims, and a dense capsule program passes on its own terms. | pass | The GPUI and browser checks stay pending by design. The validator does not drive the mounted app. |
| PL-AT-09 (in process) | PL-008, PL-009 | T-PL | `... lifecycle::pl_at_09` (2 tests); the skill pack's tests (lane's run, 8 passed) | in-process service | Inferring, generating, validating and comparing change no active configuration. A named immutable revision is published and stays inactive. Unauthorized activation and a stale base are refused. An approved activation, checked by a deterministic verifier, writes a receipt that is read back after a store restart. | pass | A deterministic verifier in process. |
| PL-AT-09 (HTTP, server and client) | PL-008, PL-009 | T-HOST, P-LIVE | `cargo test --locked -p rustyred-thg-server --lib -- theorem_tools::pattern_language_tests`; the step 5 witness and (b) of PL-AT-01 (HTTP), with `PLATINUM_PL_LIVE_APPROVAL_FILE` set | live registry/owner | The server's native door now passes the deployment's agency verifier, which is built from its session-token keys and revocations. Each approval is bound to an exact proposal (T-HOST). The server tests passed 5 of 5; before the door was wired, all 5 failed with `approval_verifier_unavailable`. The witness ran `propose_activation`, `agency_approve` with a signed session token, and `activate`. It then checked `inspect {scope}`, `generate {base: revision}` (whose `program_id` equals the selection's) and `read_receipt`. An identical retry answered `already_applied` with no writes. A stale `expected_base` was refused for both propose and activate, and so was a token without `design:activate`. The receipt and the selection read back after a restart on the same data directory. Platinum's client then did the same over HTTP. `propose_activation` against the current selection's revision returned binding `dl1-sha256:cec37fa0…` and approval request `agency-proposal:f859a06a…`. `agency_approve` used a session token signed for `user:pl-witness`. `activate` returned receipt `dl1-sha256:8a5ccb5f…`. `read_receipt` reports it as current, and `scope_state` selects the published revision `dl1-sha256:abd8898b…`. | pass | The approval was minted for the run with T's `mint_agency_approval` example; no person signed it through a product surface. Only the server's native door passes the verifier. `/mcp`, the chat agent, GraphQL, gRPC and the notes backend pass none, so they still refuse with `approval_verifier_unavailable` (T's `CRATE.md`). |
| PL-AT-09 (activation through the Lab) | PL-009 | P | none | none | Not built. The Lab composes, checks, compares, previews, publishes and reads receipts (PL-AT-07 (through the Lab) and the PL-AT-08 and PL-AT-09 Lab rows) but has no propose or activate control. | blocked | Who approves an activation the Lab proposes is an open decision (Known gaps: approval source). Remote activation stays out of the Lab until that is decided, built and verified (closeout step 6). |

Other T-PL checks:

- **Fails, predates the lane (run at head, at base and before #1210):**
  `planning_pack_content_hashes_match_canonical_payloads` compares the `pack_content_hash`
  constant written into each of the five planning packs with `stable_value_hash` of the pack's
  payload without its hash fields. Run with `cargo test --offline --locked -p
  theorem-harness-runtime --lib planning_packs` in pooled slot-2, it fails at head T-FMT, at the
  lane's base `ce442e7081` and at `de0052de98^` (`651074463b`, 2026-11-29), and passes its other
  six tests at each. The `left` (stored) and `right` (recomputed) hash lists it prints are
  byte-identical at all three revisions. So the lane did not cause the drift, and neither did
  `de0052de98` (#1210, which made the hash stream its encoding): the recomputed values are the
  same before and after it. This clone is shallow at `ddd3969f76` (#1120, 2026-11-23), the merge
  that brings in both `planning_packs.rs` and `state_hash.rs`; neither file, nor the `serde`,
  `serde_json` or `sha2` lock entries, changes between it and `de0052de98^`. A run at `ddd3969f76`
  itself was cut off when the checkout was removed during the build (outside this session), so
  whether the test failed on the day it merged is not established. The stored constants would
  need regenerating; that is outside the lane and was not done.
- **Changed expectation:** `fresh_lazy_bring_up_lists_eight_active_packs` became
  `...nine...` and asserts 9. With the new pattern-language pack there are nine active packs, four
  engineering and five planning, by the lane's count.
- **Catalog:** the checked-in catalog had 74 records while the source produced 116, because 42
  reviewed-tool descriptors were added on 2026-11-29 without a regeneration. The lane regenerated
  it; the count assertions are now 117 records (63 routed, 54 provider-only).
- **`skill_corpus`:** `cargo test --offline --locked -p api --test it skill_corpus` at T-FMT,
  pooled slot-2: 1 passed (`skill_corpus_publish_apply_and_rank_end_to_end`), 66 filtered out; a cold
  build of 75 min. A first attempt in slot-1 failed to build, not to test: two other sessions were
  building in that slot, and `api`'s unit directory was removed under this build ("failed to write
  .../build/api/.../invoked.timestamp").
- **Clippy on the lane's crates (fixed at T-CLIP):** `cargo clippy --offline --locked --keep-going
  --no-deps --all-targets` on the eight crates the lane changes (`theorem-pattern-language`,
  `theorem-design-language`, `reconstruction-engine`, `theorem-harness-runtime`,
  `theorem-harness-core`, `theorem-mcp-auth`, `api`, `rustyred-thg-server`), pooled slot-2, all
  eight linted. Findings were matched to the lines the lane adds (`git diff -U0 ce442e7081`). At
  T-FMT: 1233 distinct findings, 3 on lane lines, all warnings in lane tests (`type_complexity` in
  `tests/it/lifecycle.rs`, `needless_lifetimes` in `tests/it/validation.rs`,
  `needless_option_as_deref` in `api/src/pattern_language_tools_tests.rs`). At T-CLIP: 1230, none on lane
  lines. The run still exits 101: 24 `disallowed_methods` errors in
  `api/tests/it/resolve_tools_acceptance.rs`, a file the lane does not touch. Without `--no-deps`
  the run stops earlier, at denied lints in three dependencies the lane does not touch
  (`agpui-shell-protocol`, `agpui-contract`, `graph-linter-rules`), before seven of the eight
  crates are linted. The repository's clippy baseline is not clean, so only the lane's lines are
  held to it.
- **Format (T-CLIP):** every Rust file the lane adds now equals its own rustfmt output (edition
  2021, stdin, so no `mod` is followed); eight were not. In the three existing files the lane
  changes and that were not formatted at the base (`capability_registry_store.rs`, `api/src/lib.rs`,
  `router/native_tools.rs`), only the four rustfmt hunks that overlap the lane's lines were applied;
  each file is back to its base drift (95, 2646 and 48 lines). After T-CLIP:
  `theorem-pattern-language` and `reconstruction-engine` 70 passed; `api --lib` filtered to
  `pattern_language` 10 passed.
- **CLI surface (regenerated at T-CLI):** `cargo nextest run --offline --locked -p theorem --test
  mcp_parity -E 'test(cli_surface_artifact_is_current)'` from `apps/theorem-cli`, pooled slot-2
  (cold build 49 min). It failed at T-CLIP ("cli-surface.generated.json is stale"), then wrote the
  file under `UPDATE_CLI_SURFACE=1`, then passed (1 passed). The regenerated surface has 307 tools
  instead of 304, including `pattern_language` (`harness.design.pattern_language`, family
  `design`). Not all of the change is the lane's: the artifact was last regenerated at #1188, and the
  base `ce442e7081` already defines tools it lacks (`class_operation` in
  `api/src/class_operations.rs`, `compute`), along with later description and effect changes. The
  digest and counts cover the whole registry, so the file cannot be regenerated for the lane's entry
  alone.

## Integrated witness (PL-AT-10)

**Not run** as one sequence with a person. Each step of the witness, with what covers it so far:

1. A real thread, unsent draft, live terminal, active run and Ladybird page. DL-AT-15 and the Metal
   workbench case cover a real thread on a loopback Theorem, the draft, focus and the terminal.
   On the combined branch, DL-AT-15 (Ladybird) keeps a live Ladybird page and its lease across
   preview, activation and restore, and the mounted presence pane draws the page through its
   direct surface (GPU-AT-03, presence pane). There is no active run ID yet.
2. The Lab by its command, colors, inherited roles, a pinned icon role, the composer's shape and
   shadow: DL-AT-07, 11, 12 and 13, mounted and Metal.
3. Particles, moving-grid refraction, reduced transparency, profiling: GPU-AT-02, 05 and 06
   offscreen. The live profile (GPU-AT-08) is blocked.
4. Pattern Language from the Lab: a mounted test ran it end to end against a real loopback
   server at T-HOST (PL-AT-01 (HTTP)). It selected part of a capture, sent only the crop, inferred,
   and read the shared design back. The service's runs are traced (PL-AT-03).
5. Compose, preview, publish, activate: the Lab composes through the service, mounted and once against a
   loopback server (PL-AT-07 (through the Lab)).
   Publishing and activating over HTTP work through Platinum's client and the server
   (PL-AT-09 (HTTP, server and client)). The Lab checks, compares, stages and closes a service preview and
   publishes (PL-AT-08 and PL-AT-09 (through the Lab, mounted)), mounted against the stand-in. Against a
   live server it has read and checked through the Lab, and its compare met the refusal T-CMP
   fixes; it has no activation control. The Lab's own preview, activate and
   restore path is covered mounted (DL-AT-13, 14, 15).
6. A bad revision, restore, reopen, export and import, the web consumer: DL-AT-14 and DL-AT-16.

Still needed for the witness: the Lab's propose and activation controls, approved by the owner
through Theorem's agency authority (decided: Platinum shows the approval flow and reads the bound
receipt); a live Lab run against a server built at T-CMP; the active-run row of DL-AT-15; and a
person running the sequence against a Theorem server with session keys, capturing each step. The
owner runs it now that Ladybird is integrated into the product's presence path: since `69a3655`
the presence browser draws through its direct surface by default, with its content region and its
lease as the release value (GPU-AT-03, presence pane).

## Known gaps carried forward

- In the workbench, only the composer and the navigation sidebar draw their role's surface. The
  composer draws its shape, material (glass through the backdrop pass, on its exact outline),
  outline and elevation. A docked sidebar's glass samples its rectangle. The sidebar draws its material, edge
  color and elevation; its shape cannot show, because it meets the frame on three sides. The other roles (workspace ground, toolbar, row, status, input, content,
  popover, artifact, presence and the terminal and browser hosts) take the design's palette through
  the kit theme. The Lab draws their material, geometry and elevation on its specimens.
- The workbench resolves the design once, in the default resolution context. `AppearanceStore` sets
  only the capabilities and reduced transparency on its `ResolveOptions`; it passes no density tier
  and no surface size. The Lab's PL-AT-07 card resolves each row height itself, but the workbench's
  rows do not yet.
- The Lab's own chrome follows the revision's palette through the kit theme. It has no composer-like
  surface of its own.
- Segmented choices now announce their selection. The kit's `Selectable::selected` only paints;
  its button group also sets `toggled`, AccessKit's pressed state. Every one of the Lab's 17
  choices and on/off buttons now goes through one `chosen()` builder that does both, so it is a
  toggle button whose pressed state follows the selection. The kit's test observer reads the
  AccessKit node the platform adapter receives (`checked` is the node's toggled state).
  `design_lab_segmented_choices_announce_their_selection` covers the mode, scope and inspector
  segments, with a positive control: the segment is observed with its label "Make". Before the fix
  it failed with "design-lab-mode-make announces its selection", left `None`, right `Some(true)`.
  After it, `--test ui` passed 64 with 1 ignored and clippy reported no warnings. M15 and M16 are
  its mutations. VoiceOver itself was not run: what a person hears from a pressed toggle is the
  adapter's mapping, not observed here.
- Theorem UI's Settings lists `surface-raised` but its schema rejects it. This predates this work.
  The projector no longer emits it.
- Activation from the Lab needs a decision on who approves it. `agency_approve` returns its
  `approval_receipt_id` only to its caller, and the binding's principal is the proposer (here
  Platinum's token). A proposal made from the Lab would be approved somewhere else, and the Lab
  could not read the approval to activate with. Recommended: approve in Theorem's own surface,
  and give Platinum a readable approval receipt (or the proposal's status) to activate with.
  Until that is decided the Lab neither proposes nor activates. Platinum's client and stand-in
  already carry `propose_activation` and `activate` (P-LIFE, PL-AT-09 (HTTP, server and client)).
- The Lab's Pattern Language calls have reached a running Theorem server only in the ignored live
  tests (PL-AT-01 (HTTP), PL-AT-07 and PL-AT-09 (through the Lab)). The PL-AT-09 Lab run stopped
  at compare against the pre-fix server; it has not been re-run at T-CMP. The Lab composes,
  checks, compares, previews and publishes through the service, stages the service's proposals and
  applies the design a shared scope selected (closeout step 3) to this Mac only; it never proposes
  or activates through the service.
- The Lab's capture selection is pointer-only: a drag on the thumbnail. "Whole image" is a
  keyboard-reachable button, but a partial selection cannot be made from the keyboard.
- There is no terminal-UI or Rune consumer. `docs/plans/design-lab/projections.md` records their
  contracts only.
- Thinking Sand is unpublished. GPU-001 is an independent implementation of the proposal's shape.
- In the Lab's GPU mode, the glass specimen still lies over an almost uniform dark shader skin.
  The composer specimen now has its own choice of what lies behind it (plain, stripes or a
  gradient, still or moving), which `DL-GLASS-lab` uses; the GPU-mode specimens do not.
- The workbench composer does not overlap content until the floating-composer restyle, so in the
  workbench its glass samples only the plain ground (see the workbench role row).
- A boolean-shape role has no single outline, so its glass falls back to a frosted tint and says
  why. Paper grain is described as not drawn natively; nothing draws it.
- Only glass goes through the backdrop primitive. The design language defines `material.frost` as
  "Translucent tint (no backdrop sampling)", with a role and an opacity, so frost paints that tint.
  `CLOSEOUT-PLAN.md` step 1 first said "glass and frost" and now follows the IR. A blurred frost
  would need a new operator parameter in `theorem-design-language` (T-IR).
- `theorem-design-language` is now rustfmt-clean (edition 2021), at T-FMT, and the vendored copy
  follows it (P-FMT). The crate is new on this branch, so all of it is the change's own (RUST-004).
  Each of its 21 Rust files was formatted on its own through stdin, so no `mod` was followed; 18
  changed, and every file then equals its own rustfmt output. The hand-packed
  operator and role tables are now one field per line; the repository has one `rustfmt::skip` in
  all of `rustyredcore_THG`, so they were not exempted. A token comparison of each file before and
  after (whitespace and commas ignored) found only 9 brace pairs added or removed around a match
  arm or closure body, in 7 files; changing one literal in a copy made it report the change.
  `check-design-language-vendor.sh` failed at the old pin and passes at T-FMT (25 files). The crate
  was not compiled or tested right after the format (the SSD that holds every build target had
  812 MiB free). It has been since: at T-CLI, `cargo nextest run --offline --locked -p
  theorem-design-language` passed 83 of 83 in pooled slot-2, clippy linted it, and its dependents
  passed (Other T-PL checks: format).
- Formatting elsewhere is closed. Every Rust file this branch adds or changes in Platinum
  (`tests/gpu.rs`, `src/gpu/*.rs`, `stories.rs`, `appearance.rs`, `tests/design_store.rs`, the
  profile example, and the vendored `gpui-pre`/`gpui-pre-apple` files, which were clean at their
  import `6be0b81`) is formatted with rustfmt, edition 2024. None of that drift came from the
  desktop head `2f4188f` or LB-01's `7e3bb0e`. After the format pass: `gpui-pre-apple --lib` 37
  passed, 1 ignored; `platinum-core` 64 + 5 passed; `platinum-desktop --lib` 20; `--test ui` 63
  passed, 1 ignored; `--test gpu` 18 passed, 1 blocked; the profile example checks; clippy on the
  three packages' libraries, tests and examples reports no warnings. The evidence run that followed
  changed only `acceptance.json`'s measurements, the blocked case's message, and the particle
  collage, which is not reproducible (below).
- Presentation tokens in the Lab (closeout step 7) are fixed at P-TOKENS (`67a209a`). Radii come
  from `theme.radius` and `theme.radius_lg`; a status chip takes the design's status corner when the
  design shapes that role. The panes and the compact width are in rems (library 16.5, inspector
  22.25, mode panel at least 20.5, compact below 84.25: 231, 311.5, 287 and 1179.5 pt at 14 px
  text). Padding, spacers, label columns, the send button, specimen rows and the result specimen's
  pad use the kit's rem scale. The result specimen's frame is 76 x 44 pt at 14 px, not 78 x 46:
  `step_6_result_cards_draw_the_role_now_and_after_each_command` now derives it from the rem. Still
  literal, deliberately: the design's own geometry (surfaces, their radii, the stage width), the
  named handle, dial, track and puck targets, and the motion puck's 4 pt inset.
- The whole-window frames (P-WINDOW) show one layout gap no check covers. In a 1024-wide window the
  stage keeps the design's width and the mode panel wraps below it, so an empty strip of about
  160 pt sits between the stage and the inspector, and the Make controls are a scroll away. The
  mounted layout test asks only that the panel wrap below the stage and stay inside the window. It
  is not changed here (no restyle).

## Integration (closeout step 4)

Branch `integration/design-lab-desktop-ladybird`, created at `15a7ff5` (P's head), local only. It
combines P, `feat/platinum-desktop-1.0` at `2f4188f` and `feat/ladybird-lb-01` at `7e3bb0e` on one
vendored GPUI. Commands run from `apps/platinum-desktop` with
`CARGO_TARGET_DIR="/Volumes/SSD Samsung/cargo-target-platinum-integration"`, `CARGO_INCREMENTAL=0`,
`CARGO_BUILD_JOBS=6` and `--locked --offline`, on Rust 1.100.0, macOS 27.0.1, Apple silicon. No
lockfile was regenerated: both lines carry the same `Cargo.lock`. The target directory holds 4.9 GiB.

| Commit | Content |
| --- | --- |
| `8f2d34f` | Merge of `feat/platinum-desktop-1.0` |
| `2567f9b` | Merge of `feat/ladybird-lb-01` |
| `014bbe4` | The backdrop exclusion's oracle, failing by design |
| `6004b98` | The backdrop exclusion |
| `42a9dec` | The Metal evidence record of `6004b98` |

### Merges

**`feat/platinum-desktop-1.0`.** Git's merge base, `4724f7d`, predates `apps/platinum-desktop`, so
all 27 files both lines touch were add/add conflicts. P starts at origin/main `1c488f5`, whose tree
equals `e00a355` on the desktop line, so each file was merged three-way with `e00a355` as its base:

- 19 files changed only on P: P's version.
- 4 changed only on desktop-1.0 (the acceptance driver's fixtures, `drafts.rs`, `local_server.rs`,
  `owner_contract.rs`): desktop-1.0's version.
- 4 changed on both (`appearance.rs`, `controller.rs`, `tests/ui.rs`, `chat_client.rs`): git
  merge-file merged each with no conflicting hunk.

The result differs from `15a7ff5` in exactly desktop-1.0's 8 files (2,041 insertions, 298
deletions).

**`feat/ladybird-lb-01`.** Git's merge base, `e9b324a`, has no `apps/platinum-desktop/vendor`, so
every vendored file and the shared `[patch.crates-io]` section of `Cargo.toml` conflicted. Both lines
vendored the same pristine 0.3.15 (`6be0b81`'s tree is byte-identical to P's first import), so each
file was merged three-way with the `6be0b81` blob as base.

- `Cargo.toml`: P's, whose comment points to `vendor/PATCHES.md`.
- `Cargo.lock` and `text_system.rs`: identical on both sides.
- `build.rs` and `gpui_apple.rs`: P's; LB-01 left them pristine.
- `elements/surface.rs`: LB-01's; P left it pristine.
- `shaders.metal`: merged cleanly.
- `scene.rs`: one `PaintSurface` carries P's optional buffer, `custom` and `backdrop` and LB-01's
  `corner_radii`, `metadata` and `release`.
- `window.rs`: `paint_surface` wraps the buffer for P's optional field. `paint_custom` and
  `paint_backdrop` set LB-01's defaults.
- `metal_renderer.rs`, four conflicts:
  - imports: the union of both;
  - the completion handler: it holds P's pass textures and LB-01's release values together;
  - `draw_surfaces`: P's custom branch, then LB-01's per-format dispatch, replacing P's
    unconditional YCbCr pipeline;
  - upstream's test fills both sets of fields.
  `surface_content` gives a surface without a buffer an empty region.
- The cbindgen copy keeps P's rule: `scene.rs` is byte-identical to `gpui-pre`'s, and `window.rs`
  differs only in the two AccessKit lines.

LB-01's two `THEOREM-PATCH.md` files are folded into `vendor/PATCHES.md`, which is now the one
record. Every P row is kept verbatim (checked line by line). Each LB-01 statement is a row, with an
integration row for `PaintSurface`.

**One vendored GPUI.** `cargo tree` resolves `gpui-pre v0.3.15` and `gpui-pre-apple v0.3.15` only
from `apps/platinum-desktop/vendor`.

### Backdrop exclusion of imported frames

`plan_backdrops` (`vendor/gpui-pre-apple/src/metal_renderer.rs`) now refuses to sample an imported
frame. Take a backdrop whose capture region, sample margin included, overlaps the visible part of a
buffer-backed surface drawn earlier in the frame. That material draws its tint only, reports
`RenderDiagnosticKind::BackdropOverExternalSurface`, and is counted in `backdrop_fallbacks`.

- **Why every buffer-backed surface.** A buffer comes from outside GPUI (LB-01's BGRA browser frames,
  screen capture, protected media), and nothing marks one safe to read.
- **What stays sampleable.** Custom passes are GPUI's own and stay sampleable. A frame drawn after
  the material is not excluded.
- **No glass reason.** Glass's `FallbackReason` gains none: `glass::resolve` picks a panel's
  material before the frame, and this decision is the renderer's, made per frame and per material,
  as `BackdropOverNativeView` is.

The tests are in that file's test module and use LB-01's real imported-surface path. The frames are
IOSurface-backed `32BGRA` `CVPixelBuffer`s drawn through the BGRA surface pipeline. The glass only
blurs (blur 8, so a sample margin of 9; no refraction, rim, tint or edge light). Each frame renders
headless through `render_scene_to_image`. The tests run under one lock, and each reads only its own
renderer's diagnostics and the deltas of the two counters.

| Test | Scene (96 or 128 px frame over white) | Before (`014bbe4`) | After (`6004b98`) |
| --- | --- | --- | --- |
| `backdrop_never_samples_an_imported_frame_within_its_sample_margin` | red frame x 0..40, glass x 42..90 | fail: "glass at x = 42, beside the frame: [255, 199, 199], expected [255, 255, 255]" | pass: x 42..45 white, 1 `BackdropOverExternalSurface`, 0 captures, 1 fallback |
| `backdrop_never_samples_an_imported_frame_beneath_it` | glass x 24..72 over the frame's edge | fail: "under the glass, inside the frame: [255, 101, 101], expected [255, 0, 0]" | pass: crisp edge, the same diagnostic and counts |
| `backdrop_samples_gpui_content_in_the_same_place` (control) | the margin scene with a red GPUI quad for the frame | pass | pass: red bleeds into x = 42, 1 capture, no diagnostic |
| `backdrop_away_from_an_imported_frame_still_samples` (control) | frame x 0..32, black quad x 80..128, glass x 64..104 | pass | pass: the black edge blurs, 1 capture, no diagnostic |
| `backdrop_painted_before_an_imported_frame_still_samples` (control) | the frame drawn after the glass | pass | pass: 1 capture, no diagnostic |

`cargo test --locked --offline -p gpui-pre-apple --lib`: 35 passed, 2 failed, 1 ignored at `014bbe4`;
37 passed, 0 failed, 1 ignored at `6004b98`.

Mutations, each made on a copy of `metal_renderer.rs`, run with the filter `backdrop_`, and restored
in the same command. The restored file was `cmp`-identical to the copy, and `git diff` was empty:

- **M11:** removed the exclusion. The two exclusion tests failed with the messages above. The three
  controls passed.
- **M12:** kept the exclusion but tested the glass's bounds without the sample margin. Only the
  margin test failed (same message). The beneath test and the controls passed.

### Suite reruns at `6004b98`

| Suite | Command | Result |
| --- | --- | --- |
| Named Metal cases | `PLATINUM_GPU_CASES=DL-AT-13-workbench,DL-GLASS-workbench,DL-GLASS-lab,GPU-AT-02c,GPU-AT-03,GPU-AT-05,GPU-AT-06 cargo test --locked --offline -p platinum-desktop --test gpu` | 8 cases (the `GPU-AT-03` prefix also selects `GPU-AT-03-ladybird`): 7 passed, 0 failed, 1 blocked |
| Metal, full | `cargo test --locked --offline -p platinum-desktop --test gpu` | 19 cases: 18 passed, 0 failed, 1 blocked (`GPU-AT-03-ladybird`) |
| Metal, evidence | `PLATINUM_GPU_EVIDENCE=1 cargo test --locked --offline -p platinum-desktop --test gpu` | 19 cases: 18 passed, 0 failed, 1 blocked; committed as `42a9dec` |
| Mounted UI and desktop library | `cargo test --locked --offline -p platinum-desktop --lib --test ui` | lib 20 passed; ui 62 passed, 0 failed, 1 ignored (the Pass 4 T3 oracle smoke test, which needs `PLATINUM_T3_ORACLE_REPO`) |
| Core, Theorem client, driver | `cargo test --locked --offline -p platinum-core -p platinum-theorem -p platinum-acceptance-driver` | core lib 64, `design_store` 5, theorem lib 22, `owner_contract` 29, driver 1; 0 failed |
| Vendored renderer (LB-01's surface tests) | `cargo test --locked --offline -p gpui-pre-apple --lib` | 37 passed, 0 failed, 1 ignored. The passes include all 11 LB-01 surface tests, `render_core_video_surface` and the 5 tests above. The ignored test is `test_layout_line_breaks_ligatures_between_runs`, whose Zed font asset the published crate does not ship. |
| Production dependencies | `cargo tree --locked --offline -p platinum-desktop --edges normal`, with the guard pattern from `scripts/bundle-macos.sh` | 1,298 lines; 0 matches for servo, gstreamer, ladybird, t3-server, gpui-fast, theoremweb, platinum-t3-bridge or axum |

The same suites also ran on the merges alone, at `2567f9b` before the exclusion:

- `gpui-pre-apple --lib`: 32 passed, 1 ignored.
- Desktop: lib 20 and ui 62 passed, 1 ignored.
- The named Metal cases: 7 passed, 1 blocked.

The bundle script was not run, because it signs. Its `otool` check of the built binary was not run
either.

**Evidence run.** Every committed collage is byte-identical except `lab/gpu-particles.png`
(`magick compare -metric AE`: 30,886 pixels).

- **Where the differences are.** All at x ≥ 970, in the second frame and the heatmap. The first
  frame is identical.
- **Why.** The case takes its frames 400 ms of wall-clock time apart while the field animates in
  real time. Two reruns of `GPU-AT-02-lab` alone on this tree differed from each other in 38,538
  pixels.
- **Conclusion.** The change is timing, not the integration. `FIDELITY-SEAL.md` takes the new hash
  and says so.

The record's other changes:

- the `GPU-AT-05` limitation text (it now names both exclusion rules);
- the two Lab motion counts (405,690 and 374,889);
- device and texture identities, and timings;
- `GPU-AT-08-offscreen`'s `device_allocated_bytes_max`, from 42,762,240 to 44,859,392 (+2 MiB) in
  all five states.

That value is `MTLDevice.currentAllocatedSize` for the whole suite process. LB-01's added
`surfaces_bgra` pipeline is the likely source, but it was not isolated.

### Remaining prerequisites

- **LB-01's work in progress.** Nine uncommitted files in the LB-01 lane's checkout, including
  `crates/platinum-surface`, are on no branch, so nothing here mounts a Ladybird view.
- **A Ladybird build.** There is no Ladybird crate or build in this head's manifest or lock.

They block these tests:

- `GPU-AT-03-ladybird`, the external frame-lease regression. It blocks itself while no Ladybird
  crate is present.
- The Ladybird feature and frame-lease half of `GPU-AT-09`.
- The Ladybird page in `PL-AT-10` step 1.
- The exclusion with a real Ladybird frame under the workbench's glass. The exclusion is proven
  with synthetic BGRA frames at the same IOSurface path, not with Ladybird's own output.

### Found and not fixed

- **A desktop SCM test is flaky.** `multi_repo_git_selected_hunk_commit_and_stale_head_refusal`
  (from #29) failed 1 of 3 runs alone and 1 of 3 full `--test ui` runs on the integrated head:
  `git ["add", "external.txt"] failed: fatal: Unable to create '.../repo-alpha/.git/index.lock':
  File exists.` It looks like the test's `git add` racing the app's own git refresh on the same
  repository. It belongs to the desktop lane and is left to it. It recurred at P-PL07 in 2 of 3
  full `--test ui` runs at a load average near 30, and passed 3 of 3 runs alone.
- **The particle collage is not reproducible.** `lab/gpu-particles.png` depends on wall-clock
  timing. The seal's "reproduced byte for byte across four runs" held at `b0130bb`, but not on the
  loaded machine at `6004b98`. A time-stepped capture would make it stable.
- **The exclusion is by bounds.** A frame hidden under later opaque GPUI content still excludes a
  material over it. This is conservative: it costs glass, and it never leaks pixels.
- **Glass can report "glass" while drawing tint.** A panel resolved to glass reports glass in its
  status while the renderer draws its tint over an imported frame. The renderer's diagnostic says
  so; the panel's status does not. `BackdropOverNativeView` already behaves this way.
- **Formatting drift.** `metal_renderer.rs` and `custom_pass.rs` carried rustfmt drift from P's
  patches (34 and 6 lines). The lines added here added none. Fixed after integration: both are
  formatted in full (see the known gaps).

### Combined with Ladybird presence (`09849ed`)

Branch `integration/design-lab-ladybird-combined`, pushed to origin at `09849ed`. It merges P's
`0f2e352` with `feat/platinum-theo-ladybird-presence` at `3636707` (the presence lane's
published integration checkpoint, verified with `git ls-remote`). It is a checkpoint for
reconciliation: nothing is merged to main, and the presence lane's branch is untouched. Commands run
from `apps/platinum-desktop` with
`CARGO_TARGET_DIR="/Volumes/SSD Samsung/cargo-target-platinum-combined"` and `--locked --offline`, on
the resolved tree that was then committed unchanged as `09849ed`.

Five files conflicted:

- `workbench.rs`: the presence lane's chrome split is the base and P's changes are replayed on it.
  The profile-recovery banner sits in the center column. The presence browser is hidden while a
  focused surface (the Lab, settings) is open. The presence lane's "Devices" label is kept.
- `local_server.rs`: both lanes' fields and routes.
- `platinum-desktop/Cargo.toml`: both `[[test]]` targets; `presence_screenshots` requires the
  `ladybird-presence` feature.
- `Cargo.lock`: the union of both lanes' dependencies, checked with
  `cargo metadata --offline --locked`.
- `README.md`: both lanes' notes.

| Suite | Command | Result |
| --- | --- | --- |
| Default features, core and Theorem client | `cargo test --offline --locked -p platinum-core -p platinum-theorem` | 147 passed, 0 failed, over nine targets: 77 (the core library, P's 67 plus the presence lane's), 8 (`design_store`), 4, 26 (the Theorem client library), 1, 2, 29, 0, 0. The kept log has the totals without the target names past the first. |
| Default features, desktop | `cargo test --offline --locked -p platinum-desktop` | lib 20; `ladybird_presence_ui` 0 (the feature is off); `--test ui` 65 passed, 1 ignored |
| Presence feature | `cargo test --offline --locked --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence` | desktop lib 20; `--test ui` 65 passed, 1 ignored; ladybird lib 4; `ladybird_live_and_metal` 2 passed, 2 failed; theo lib 2; `programmable_forms` 4 |

The three failures are this Mac's, not the merge's. They are blocked, not passed:

- `PTL-AT-02`: "Expected Ladybird 2026.49.1 hub binary at
  /Applications/Ladybird.app/Contents/MacOS/ladybird-hub".
- `PTL-AT-04/05/11/14`: "Real Ladybird driver must be installed at
  /Applications/Ladybird.app/Contents/MacOS/ladybird-driver".
- `PTL-AT-18`, the mounted witness: `BinaryMissing("/Applications/Ladybird.app/Contents/MacOS/ladybird-driver")`.

The presence lane runs them on the Mac mini, where Ladybird is installed.

Not run on the combined head: `--test gpu`, the vendored renderer's `backdrop_` tests, and the
`cargo tree` production-dependency guard.

**Open row: glass over a mounted browser frame.** The two lanes agreed one seam on GPUI 0.3.15:

- External frames enter through `surface(CVPixelBuffer)`, which paints a `PaintSurface` with an
  `image_buffer`.
- The presence lane owns the IOSurface import and the lease release.
- This lane owns `plan_backdrops` and `vendor/PATCHES.md`.

At `3636707` the mounted `presence_browser.rs` still captures a frame, reads it back and paints it
as `img(RenderImage)`. That is a sprite, not a buffer-backed surface, so the backdrop exclusion does
not apply and a glass role over the presence browser can sample its pixels. The row stays open until
the mounted path paints through `surface(CVPixelBuffer)`, with the readback kept only as a metered
fallback.

### Re-pinned at `392cb02`

`971b6a5` merges the Lab half of P-SHARED (`bcc25b6`) into `09849ed`. Only `local_server.rs`
conflicted, and it is resolved as a union. The presence lane's keep, objects, figure-expression,
xanadu and responsibilities routes and resources stay. This lane's native tool route and Pattern
Language stand-in are added beside them. Clippy then failed on this lane's own `09849ed`
resolution of `workbench.rs`: a redundant controller clone on the Settings back button
(`clippy::redundant_clone`, denied in the workspace). `392cb02` removes it, and is pushed to origin.

| Suite | Command | Result |
| --- | --- | --- |
| Default features, core and Theorem client | `cargo test --offline --locked --no-fail-fast -p platinum-core -p platinum-theorem` | On the resolved tree committed as `971b6a5`: the same nine targets, all passed (77, 8, 4, 26, 1, 2, 29, 0, 0). |
| Default features, desktop | `cargo test --offline --locked --no-fail-fast -p platinum-desktop` | At `392cb02`: lib 20; `--test ui` 66 passed, 1 ignored. |
| Presence feature | `cargo test --offline --locked --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence` | On `971b6a5`'s tree: desktop lib 20; `--test ui` 66 passed, 1 ignored; `ladybird_presence_ui` 0 passed, 1 failed; ladybird lib 4; `ladybird_live_and_metal` 2 passed, 2 failed; theo lib 2; `programmable_forms` 4. |
| Lints | `cargo clippy --offline --locked -p platinum-desktop -p platinum-theorem -p platinum-core --tests` | At `392cb02`: no warnings. |

The three failures are the same blocked Ladybird cases as at `09849ed` (PTL-AT-02, PTL-AT-04/05/11/14,
PTL-AT-18), each for the missing `/Applications/Ladybird.app` binaries. The presence-feature run
was not repeated after `392cb02`, which changes only the Settings back button's closure.

### Re-pinned at `6b4f3d8`

Neon published `ffa7bb9` on `feat/platinum-theo-ladybird-presence`, a fast-forward from `3636707`.
It adds the Hub backing-store lease, the `DirectGpuiSurface` presentation mode, the detached
window, the Rune companion lifecycle and `GIT_OPTIONAL_LOCKS=0` on read-only SCM queries. `0dc677b`
merges it into `392cb02` with no conflicts; none of the files Neon listed as protected changed.
`6b4f3d8` then merges P-CROP (`1fd1af0`). Only `platinum-core`'s dependency list in `Cargo.lock`
conflicted (`png` against `proptest`); it is resolved as a union, and `cargo metadata --locked`
accepts it. `6b4f3d8` is pushed to origin.

| Suite | Command (`--offline --locked`, `CARGO_BUILD_JOBS=4`) | Result at `6b4f3d8` |
| --- | --- | --- |
| Core and Theorem client | `cargo test --no-fail-fast -p platinum-core -p platinum-theorem` | core 83 lib, 8 `design_store`, 4 `properties`; theorem 27 lib, 1 `canonical_owners`, `live_theorem_main` 1 passed and 1 ignored (Neon marked the live origin test ignored), 29 `owner_contract` |
| Desktop, default features | `cargo test --no-fail-fast -p platinum-desktop` | lib 20; `--test ui` 67 passed, 1 ignored |
| Presence feature | `cargo test --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence` | desktop lib 20; `--test ui` 67 passed, 1 ignored; `ladybird_presence_ui` 0 passed, 1 failed; ladybird lib 4; `ladybird_live_and_metal` 2 passed, 3 failed; theo lib 2; `programmable_forms` 4 |
| Lints | `cargo clippy --tests` on desktop, theorem and core; and with the presence feature on desktop, ladybird and theo | exit 0; the only warnings are the four manifests without `[lints]` (theo, presence, companion, frame), as at `392cb02` |

The four failures each name a missing binary under `/Applications/Ladybird.app/Contents/MacOS`:
PTL-AT-18 and PTL-AT-04/05/11/14 the driver, PTL-AT-02 and Neon's new PTL-AT-03 the hub. Neon's
`DirectGpuiSurface` path compiles against this vendored `gpui-pre-apple`; it was not exercised
live here. Neon's `apps/theo-rune` tests and `bundle-macos.sh` were not run at this head.

### Re-pinned at `4a9c12b`

Neon's branch is still at `ffa7bb9`, so nothing new comes from the presence lane. `4a9c12b`
merges P-DEST (`4482eb7`) and P-SPILL (`e134cad`) into `6b4f3d8`. One file conflicted:
`platinum-theorem/src/local_server.rs`, where both sides added imports (the resource types from
the presence lane and `TOOL_RESULT_FETCH_TOOL` from P-SPILL). Both import sets are kept;
`cargo metadata --offline --locked` accepts the lock. `4a9c12b` is pushed to origin.

| Suite | Command (`--offline --locked`, `CARGO_BUILD_JOBS=4`) | Result at `4a9c12b` |
| --- | --- | --- |
| Core and Theorem client | `cargo test -p platinum-core -p platinum-theorem` | core 83 lib, 8 `design_store`, 4 `properties`; theorem 27 lib, 1 `canonical_owners`, `live_theorem_main` 1 passed and 1 ignored, 33 `owner_contract` (the four new spill tests) |
| Desktop, default features | `cargo test -p platinum-desktop` | lib 20; `--test ui` 69 passed, 1 ignored (the crop and spill tests added since `6b4f3d8`) |
| Presence feature | `cargo test --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence` | desktop lib 20; `--test ui` 69 passed, 1 ignored; `ladybird_presence_ui` 0 passed, 1 failed; ladybird lib 4; `ladybird_live_and_metal` 2 passed, 3 failed; theo lib 2; `programmable_forms` 4 |
| Lints | `cargo clippy --tests` on desktop, theorem and core; and with the presence feature on desktop, ladybird and theo | exit 0; only the four manifests without `[lints]` warn, as before |

The four failures are the same missing Ladybird binaries as at `6b4f3d8`: `BinaryMissing(".../ladybird-driver")`
for PTL-AT-18, the driver for PTL-AT-04/05/11/14 and the hub for PTL-AT-02 and PTL-AT-03.

### Re-pinned at `0255fec`

Neon's branch is still at `ffa7bb9`, so nothing new comes from the presence lane. `0255fec`
merges the Design Lab commits `ee27c93`, `a7eae52`, `a3314bc`, `2090694`, `e6f5c31` and
`451aac8` into `4a9c12b`, without conflicts.

| Suite | Command (`--offline --locked`, `CARGO_BUILD_JOBS=4`) | Result at `0255fec` |
| --- | --- | --- |
| Core and Theorem client | `cargo test -p platinum-core -p platinum-theorem` | core 83 lib, 8 `design_store`, 4 `properties`; theorem 27 lib, 1 `canonical_owners`, `live_pattern_language` 1 ignored, `live_theorem_main` 1 passed and 1 ignored, 34 `owner_contract` (the compose stand-in test added) |
| Desktop, default features | `cargo test -p platinum-desktop` | lib 20; `--test ui` 72 passed, 3 ignored (the two live Lab tests are ignored by design) |
| Presence feature | `cargo test --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence` | desktop lib 20; `--test ui` 72 passed, 3 ignored; `ladybird_presence_ui` 0 passed, 1 failed; ladybird lib 4; `ladybird_live_and_metal` 2 passed, 3 failed; theo lib 2; `programmable_forms` 4 |
| Lints | `cargo clippy --tests` on desktop, theorem and core; and with the presence feature on desktop, ladybird and theo | exit 0 |

The four failures are the same missing Ladybird binaries as at `4a9c12b`: `BinaryMissing(".../ladybird-driver")`
for PTL-AT-18, the driver for PTL-AT-04/05/11/14 and the hub for PTL-AT-02 and PTL-AT-03.
`/Applications/Ladybird.app` is absent on this machine. The SCM index-lock flake recorded on
`feat/design-lab-1.0` did not recur in either full `--test ui` run here; Neon's `ffa7bb9`
(optional locks off for read-only SCM queries) is in this head.

### Re-pinned at `a74a461`

Neon's branch is still at `ffa7bb9`. `a74a461` merges the 15 Design Lab commits `169d15d` to
`1aa6a0f` (check, compare, preview and publish from the Lab; the comparison without measured
features; the re-vendored `theorem-design-language` at `7d061825fe`; the ledger splits; the rem and
theme tokens; the whole-window frames; the live Lab record) into `174ae82`, without conflicts.
`tests/ui.rs` and `Cargo.lock` were merged automatically; `acceptance.json`, `gpu.rs` and
`design_lab.rs` are identical to `feat/design-lab-1.0`.

| Suite | Command (`--offline --locked`, `CARGO_BUILD_JOBS=4`) | Result at `a74a461` |
| --- | --- | --- |
| Core and Theorem client | `cargo test -p platinum-core -p platinum-theorem` | core 83 lib, 8 `design_store`, 4 `properties`; theorem 27 lib, 1 `canonical_owners`, `live_pattern_language` 2 ignored, `live_theorem_main` 1 passed and 1 ignored, 39 `owner_contract` |
| Desktop, default features | `cargo test -p platinum-desktop --lib --test ui` | lib 20; `--test ui` 74 passed, 4 ignored (the Pass 4 smoke test and the three live Lab tests) |
| Presence feature | `cargo test --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence --lib --tests` | desktop lib 20; `--test ui` 74 passed, 4 ignored; `ladybird_presence_ui` 0 passed, 1 failed; ladybird lib 4; `ladybird_live_and_metal` 2 passed, 3 failed; theo lib 2; `programmable_forms` 4 |
| Lints | `cargo clippy --tests` on desktop, theorem and core; and with the presence feature on desktop, ladybird and theo | exit 0 |

The four failures are the missing Ladybird binaries again: `BinaryMissing(".../ladybird-driver")`
for PTL-AT-18, the driver for PTL-AT-04/05/11/14 and the hub for PTL-AT-02 and PTL-AT-03.
`/Applications/Ladybird.app` is absent. The Metal suite (`--test gpu`) was not run on this head;
it passed on `feat/design-lab-1.0` at P-WINDOW (19 of 20, `GPU-AT-03-ladybird` blocked).

### Ladybird on this Mac (at `6052baa`)

Ladybird 2026.49.1 is installed in `/Applications/Ladybird.app` from the release's
`ladybird-2026.49.1-macOS-arm64.dmg`; `ladybird-driver --version` reports `Version 2026.49.1`.
On `1f813db` this head adds DL-AT-15 (Ladybird) (`34f9557`), GPU-AT-03-ladybird (`116a06e`) and a
clippy fix in the GPU-AT-06 case (`6052baa`). Neon's branch is still at `ffa7bb9`. Commands run
from `apps/platinum-desktop` with `--offline --locked`, `CARGO_BUILD_JOBS=4` and
`CARGO_INCREMENTAL=0`. PTL-AT-18 needs `PLATINUM_THEO_RUNE_BIN` set to a `theo-rune` build
(`cargo build --locked --bin theo-rune` in `apps/theo-rune`); without it, PTL-AT-18 fails.

| Suite | Command | Result |
| --- | --- | --- |
| Presence feature | `PLATINUM_THEO_RUNE_BIN=... cargo test --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence --lib --tests` | At `116a06e`: desktop lib 20; `ladybird_presence_ui` 1 passed (PTL-AT-18); `--test ui` 75 passed, 4 ignored; ladybird lib 4; `ladybird_live_and_metal` 4 passed, 1 failed (PTL-AT-02 direct hub, below); theo lib 2; `programmable_forms` 4. |
| Ladybird live, repeated | `cargo test -p platinum-ladybird --test ladybird_live_and_metal`, 18 more runs | 16 passed all five cases. 2 failed one case each; one failure was captured by name, PTL-AT-02 direct hub. |
| Metal, presence feature | `cargo test -p platinum-desktop --features ladybird-presence --test gpu` | At `116a06e`: 20 cases, 20 passed. `GPU-AT-03-ladybird` alone: 3 of 3 runs passed. |
| Metal, default features | `cargo test -p platinum-desktop --test gpu` | At `116a06e`: 20 cases, 19 passed, 0 failed, 1 blocked (`GPU-AT-03-ladybird`, which names the missing feature). |
| Metal evidence | `PLATINUM_GPU_EVIDENCE=1 cargo test -p platinum-desktop --features ladybird-presence --test gpu` | At `6052baa`: 20 cases, 20 passed. `evidence/gpu/acceptance.json` now records `GPU-AT-03-ladybird` as passed, with its measurements. Two workbench collages were rewritten for this head's chrome (hashes in `FIDELITY-SEAL.md`); every other collage is byte-identical. |
| Lints | `cargo clippy -p platinum-desktop --test gpu`, with and without `--features ladybird-presence` | At `116a06e`: exit 101 on one denied `redundant_clone` in `at06_fallbacks` (from `14bcbf3`; the function is identical at `1f813db`, so the base fails the same way). At `6052baa`: exit 0. Nothing is reported on the lines these commits add. |

**Found and not fixed (presence lane).** These were in Neon's files and were reported to that lane.
All three are now fixed: the first by Neon at `c84dd23`, the other two at `69a3655` on Neon's
seam (see "The presence browser on its direct surface" below).

- **The hub can return a frame from before the page painted.** `recv_next_presented_frame`, after
  load-finish, returns the pending pre-load frame when no newer frame arrives within its 100 ms
  receive. PTL-AT-02's direct-hub case then reads white (`[255, 255, 255, 255]`) where the page is
  emerald: 3 failed runs of 19 (two of them captured by name). GPU-AT-03-ladybird does not depend on it: it checks each
  frame through the bridge's own composite and supersedes a stale one.
- **The direct surface draws Ladybird's resize slack.** Ladybird pads its backing stores and
  presents the page in the top-left part. The bridge's composite crops to the presented rect, but
  `presence_browser.rs` calls `surface(cv_buf)` with no content region, so in
  `DirectGpuiSurface` mode the page is drawn shrunk inside the padded buffer. GPU-AT-03-ladybird
  shows the fix: `SurfaceMetadata { content: Some(<presented rect>), .. }` with a fill fit.
- **The direct surface's lease is not its release value.** In `DirectGpuiSurface` mode the reader
  lease is returned on the UI thread at the next frame, not through `Surface::release`, so it is
  not held until the GPU has finished the frame that read it. GPU-AT-03-ladybird's `ReaderLease`
  is the shape: a guard holding the pool, whose drop returns the lease and fires a retired slot's
  producer release.

**Open row: glass over a mounted browser frame.** Closed at `69a3655` (below). As it stood at
`6052baa`: the renderer side is proven with Ladybird's own frames: glass over a buffer-backed
Ladybird surface is refused and counted, and glass elsewhere samples (GPU-AT-03-ladybird). At
`ffa7bb9` the mounted presence browser still defaults to `FallbackCpuRenderImage`
(`img(RenderImage)`), which the exclusion does not see. The row closes when the default is the
direct surface with the content region and the release value above, the readback kept only as a
metered fallback.

### The presence browser on its direct surface (at `a273581`)

`e08993b` merges Neon's `c84dd23` (`feat/platinum-theo-ladybird-presence`), which fixes the hub's
post-load frame race and adds `SurfaceLeaseGuard` (a `Send + Sync` guard whose last drop returns
the reader lease and fires a retired slot's backing-store release) with a seam for the presented
rect. On that seam, at Neon's request:

- `69a3655`: `PresenceBrowserView::new` starts in `DirectGpuiSurface` on macOS when its Metal
  bridge is available, and in the metered `FallbackCpuRenderImage` readback otherwise.
  `build_direct_gpui_surface` gives the surface the hub's presented rect as its content region
  (top-down, premultiplied) and the reader's `SurfaceLeaseGuard` as its release value. The
  vendored `gpui-pre` surface element fits the content region instead of the whole buffer, so a
  padded backing store keeps the page's aspect ratio under `Contain` (`vendor/PATCHES.md`, LB-01).
  PTL-AT-18 asserts the new default and then selects the readback, so the fallback stays covered.
- `a273581`: GPU-AT-03 (presence pane), above, with its mutations.

The open row closes as it was stated: the mounted pane now draws Ladybird's frames as a
buffer-backed surface, which the renderer's exclusion refuses to sample under glass. That
refusal is proven on the same primitive with Ladybird's frames (GPU-AT-03-ladybird); no case
puts glass over the mounted pane itself.

Commands from `apps/platinum-desktop` with `--offline --locked`, `CARGO_BUILD_JOBS=4` and
`CARGO_INCREMENTAL=0`; PTL-AT-18 with `PLATINUM_THEO_RUNE_BIN` set as above.

| Suite | Command | Result at `a273581` |
| --- | --- | --- |
| Presence feature | `PLATINUM_THEO_RUNE_BIN=... cargo test --no-fail-fast -p platinum-desktop -p platinum-ladybird -p platinum-theo --features platinum-desktop/ladybird-presence --lib --tests` | desktop lib 20; `ladybird_presence_ui` 2 passed (PTL-AT-18 and Neon's PTL-AT-03); `--test ui` 75 passed, 4 ignored; ladybird lib 4; `ladybird_live_and_metal` 6 passed; theo lib 2; `programmable_forms` 4. |
| Ladybird live, repeated | `cargo test -p platinum-ladybird --test ladybird_live_and_metal`, 20 more runs | 20 of 20 passed all six cases (21 of 21 with the suite run). At `6052baa` it failed 3 of 19. |
| Metal, presence feature, evidence | `PLATINUM_GPU_EVIDENCE=1 cargo test -p platinum-desktop --features ladybird-presence --test gpu` | 21 cases, 21 passed. `evidence/gpu/acceptance.json` adds GPU-AT-03-presence with its measurements. Every collage is byte-identical to `6052baa`'s, so `FIDELITY-SEAL.md` is unchanged. |
| Metal, default features | `cargo test -p platinum-desktop --test gpu` | 21 cases, 19 passed, 0 failed, 2 blocked (`GPU-AT-03-ladybird` and `GPU-AT-03-presence`, each naming the missing feature). |
| Desktop, default features | `cargo test -p platinum-desktop --lib --test ui` | lib 20; `--test ui` 74 passed, 4 ignored on the second run. The first run failed `pass4_r3_unresolved_send_blocks_enter_and_retry_replays_the_same_envelope` on its 4 s wall-clock wait ("timed out waiting for async condition after 4s"); alone it passed 5 of 5. The default build does not compile `presence_browser`, and the surface element's new fit applies only to a surface with a content region, which no default-feature code sets. |
| PTL-AT-19 | `PLATINUM_SCREENSHOT_DIR=<scratch> cargo test -p platinum-desktop --features ladybird-presence --test presence_screenshots` | Both frames written. The pane reads "Direct GPUI PaintSurface (1024x700)" and shows the page at its own shape. The harness asserts nothing, so this is a look, not a check; its frames are not committed. |
| Lints | `cargo clippy -p platinum-desktop --tests`, with and without `--features ladybird-presence` | exit 0; nothing reported on any line here (the four `[lints]` manifest notices are the sibling crates' own). |

**A shared-theme leak, found and fixed in the new case.** Its first full evidence run changed
GPU-AT-05 and GPU-AT-06's collages: their text drew smaller. The case put the app's appearance on
the kit theme, a global the later cases share, without restoring it, which the helper's own
contract asks of every case. With the restore, as GPU-AT-02-lab and DL-GLASS-lab do it, every
collage is byte-identical again. Filtered runs (the mutations) were not affected. That first run
also changed `lab/gpu-particles.png` (the second frame's particles), which GPU-AT-02-lab draws
before the new case runs; the next run matched the committed frame, so that difference was
between runs, not from this change.
