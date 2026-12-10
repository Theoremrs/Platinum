# Platinum Graph Workbench — Mental Model Amendment 1.0 Verification Ledger

**Date:** December 10, 2026 (UTC)  
**Branch:** `gemini/platinum-mental-modeling-e2e-20261210`  
**Base Revision:** `origin/main` (`1c488f5c8de5a53a76ff4e09b5d67fcf4993be94`)  
**Implementation Revision (prior to this ledger commit):** `daf3d6a`  
**Environment:** Linux `x86_64` (`Linux theorem-t3-dev 6.1.189-s2`), Rust `1.100.0 (0ef1bc386 2026-11-09)` inside `apps/platinum-desktop/` (root pins `1.97.1`), GPUI Kit `0.12.0` (`gpui-pre 0.3.15`), X11 (`xvfb-run`), Mesa Vulkan software adapter (`llvmpipe`, LLVM 22.1.2).

---

## 1. Workflow Activation & Honesty Notice

- **`/Ub` Mode (`ub-mode`)**: Located and activated from `/home/sprite/.agents/skills/ub-mode/SKILL.md` (SHA-256 `4120873db2e3681ea9b7de4d7105fc9d3406657c9ada91ce77b9b3c4962f3202`). Followed *First Make it Work* → *Then Make it Right* → *Practice* (TDD, pure core logic isolated from GPUI/IO, small ordered commits, explicit action log in §7). Companion CLIs (`crapper`, `dryer`, `mutator`) are **not installed** in this Sprite environment; no fabricated metrics are reported for them.
- **`mental-modeling` Skill**: **Not installed** as a local skill file on this Sprite; its 5-step workflow reproduced in `sources/MENTAL-MODELING-AGENT-HANDOFF.md` and `sources/PLATINUM-MENTAL-MODEL-AMENDMENT-1.0.md` was followed directly.
- **Missing Original `GWB-1.0` Package**: The 4 original `GWB-1.0` specification/acceptance files (`SPEC-GPUI-GRAPH-WORKBENCH-1.0.md`, `ACCEPTANCE-GPUI-GRAPH-WORKBENCH-1.0.md`, `acceptance/cases.json`, `VALIDATION-REPORT.md`) are **not present** in this repository or any accessible checkout on this Sprite (documented in `sources/PROVENANCE.md` and `SPEC-RECONCILIATION.md`). All known inherited obligations (126 requirement IDs, 34 executable cases, 45 supplemental scenarios, 18 residual gates) are preserved without renumbering or deletion; **full `GWB-1.0` conformance is NOT claimed**.
- **Separate Evidence Authorities**: Automated contract tests, mounted GPUI UI tests, Vulkan offscreen captures, and acceptance-driver runs **never** satisfy human usability (`GWB-MM-T07`, `GWB-GATE-011`, `GWB-AT-DES-014`) or independent human developer adoption (`GWB-MM-T08` human leg). Those remain explicitly `human_not_assessed`.

---

## 2. Exact Verification Commands & Observed Results

| Verification Check | Exact Command | Result | Evidence Tier |
| --- | --- | --- | --- |
| Workspace formatting | `cd apps/platinum-desktop && cargo fmt --all -- --check` | **PASSED** (exit 0) | Source check |
| Workspace clippy strict | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo clippy --workspace --all-targets -- -D warnings` | **PASSED** (exit 0, 0 warnings across all 6 crates and all test targets) | Static analysis |
| Standalone Theorem-independence | `cd apps/platinum-desktop && cargo tree -p gpui-graph-workbench --edges normal --depth 1` | **PASSED**: depends ONLY on `serde`, `serde_json`, `sha2`, `thiserror`, `uuid` (zero `platinum-theorem`, zero `platinum-core`, zero `gpui-kit`) | Dependency invariant |
| Browser-free native desktop | `cd apps/platinum-desktop && cargo tree -p platinum-desktop --edges normal --prefix none \| grep -iE "servo\|webkit\|webview\|chromium\|electron\|cef\|wry\|tao"` | **PASSED**: zero matches (`CONFIRMED: ZERO webview/browser deps`) | Dependency invariant |
| `gpui-graph-workbench` unit, contract & `T08` tests | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo test --locked -p gpui-graph-workbench` | **PASSED**: 6 passed, 0 failed (`types` 1, `workbench_contract` 4, `independent_consumer` 1) | Real standalone owner + disk readback |
| `platinum-core` unit tests (incl. steering projector) | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo test --locked -p platinum-core` | **PASSED**: 55 passed, 0 failed (includes `steering_projector_distinguishes_accepted_applied_result_and_undelivered_on_end`) | Pure domain contract |
| `platinum-theorem` unit & owner contract tests | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo test --locked -p platinum-theorem --features local-server` | **PASSED**: 37 passed, 0 failed (17 unit + 20 `owner_contract`, including `run_message_command_distinguishes_accepted_applied_result_rejection_and_sibling_isolation`) | Real HTTP+SSE wire fidelity against `LocalTheoremServer` |
| `platinum-t3-bridge` tests | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo test --locked -p platinum-t3-bridge` | **PASSED**: 1 passed, 0 failed | Bridge unit check |
| Mounted GPUI UI suite (`GWB-MM-T01`–`T06`) | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo test -p platinum-desktop --test graph_workbench_ui` | **PASSED**: 6 passed, 0 failed in 0.98s (mounted `WorkbenchView` + `TestWindowExt` + `WorkbenchOwner::read_disk_snapshot` + real `LocalTheoremServer` + measured layout bounds) | Mounted native GPUI + independent owner readback |
| Existing mounted GPUI UI suite (`tests/ui.rs`) | `cd apps/platinum-desktop && CARGO_BUILD_JOBS=3 cargo test --workspace --locked` | **43 passed, 1 pre-existing Linux-vs-macOS failure, 1 ignored**: `an_edited_shortcut_stops_answering_at_its_old_chord` fails on Linux at `tests/ui.rs:5087` (`left: ["super-n"]`, `right: ["cmd-n"]` — GPUI formats the platform meta modifier as `super` on Linux vs `cmd` on macOS); `pass4_at_23_smoke_t3_replay_text_reaches_platinum_transcript` ignored (no `PLATINUM_T3_ORACLE_REPO`). Zero regressions from Graph Workbench changes. | Mounted native GPUI regression |
| Native Linux window launch (`--verify-window`) | `cd apps/platinum-desktop && xvfb-run -a ./target/debug/platinum-desktop --profile-dir /tmp/platinum-verify-gwb --verify-window` | **PASSED** (exit 0 on Vulkan `llvmpipe`): emitted valid `WorkbenchObservation` JSON with `"active_surface":"home"`, `"workbench_canvas_count":0`, `"workbench_dispatch_count":0`, `"workbench_steering_run_id":null` | Real compiled native desktop binary launch |
| Real Vulkan WGPU offscreen screenshots | `cd apps/platinum-desktop && PLATINUM_SCREENSHOT_DIR=<captures-dir> xvfb-run -a cargo test -p platinum-desktop --test workbench_screenshots` | **PASSED** (exit 0): rendered 6 Retina (`2720×1680`) PNGs across Idle Home, Empty Workbench Home, Task A (`270 USD` & `30 USD` with typed wires), `T02` incompatible-connection refusal, Task B Compact Overview, and Expanded Operate steering; all 6 visually inspected | Real Vulkan WGPU offscreen render + visual inspection |
| Native Acceptance Driver E2E JSON-RPC | `platinum-acceptance-driver --native-build target/debug/platinum-desktop` executing `hello`, `graph_workbench_cold_start` (`120,80,50` → refusal → `250 USD` → `270 USD` → `30 USD` → close/reopen), `owner.read(workbench.disk_snapshot)` | **PASSED**: `r1=250 USD`, `r2=270 USD`, `r3=30 USD`, `bad_connect_accepted=false`, `disk_dispatch_count=3`, `disk_results=3` | Real acceptance-driver protocol + disk owner oracle |

---

## 3. Amendment Acceptance Cases (`GWB-MM-T01` through `GWB-MM-T08`)

| Case ID | Status | What Was Executed & Observed | Remaining / Blocked Boundaries |
| --- | --- | --- | --- |
| **GWB-MM-T01 — Cold start** | **Automated native leg PASSED** | Executed in mounted GPUI (`gwb_mm_t01_cold_start_estimate_create_run_revise_reuse_reopen_without_redispatch`), standalone contract test, native `--verify-window`, Vulkan offscreen render, and `platinum-acceptance-driver`. Verified zero pre-created items, visible entry → New canvas → `120, 80, 50 (USD)` → `"sum"` search → Total → `"Uses this result"` connection → `Pending` distinct from `Completed` → `250 USD` → edit `80→100` marks `250 USD` stale without auto-rerun → explicit rerun `270 USD` → canonical `ResultId` reuse in `300−270=30 USD` → close & full window reconstruction → reopen with `WorkbenchOwner::read_disk_snapshot().dispatch_count == 3`. | Human discovery & comprehension assessed separately under `GWB-MM-T07`. |
| **GWB-MM-T02 — Block and recover** | **Automated native leg PASSED** | Executed in mounted GPUI (`gwb_mm_t02_incompatible_connection_and_dependency_removal_recovery`) and standalone contract test. Verified `TextDocument → Total.values` local refusal retaining authored cards/values verbatim, keyboard recovery to `250 USD`, and advertised dependency removal (`dep.exchange_rate_table` on `Convert USD to EUR`) surfacing local blocker & execution refusal (`dispatch_count` unchanged) followed by visible `"Restore"` recovery producing `225 EUR`. | Human interpretation assessed separately under `GWB-MM-T07`. |
| **GWB-MM-T03 — Steer the intended work** | **Loopback owner leg PASSED; live commercial provider leg BLOCKED** | Executed in mounted GPUI (`gwb_mm_t03_active_agent_compact_expand_steer_stages_rejection_recovery_and_sibling_isolation`) and `platinum-theorem` `owner_contract` against real loopback `LocalTheoremServer` implementing Theorem's exact `POST /v1/theorem/agent/stream/{run_id}/commands` (`{"command":"message"}`) + `CHAT.MESSAGE.INBOUND` / `CHAT.MESSAGE.DELIVERED` wire contract. Verified compact overview showing both `run-a` and sibling `run-b`, compact control → expand → `409 checkpoint_busy` owner rejection retaining draft & target → retry `AcceptedQueued` (distinct from `Applied`) → collapse/reopen preserving draft/target/record → checkpoint application → `ReflectedInResult`, with independent server readback confirming `run-b` received 0 messages. | **Blocked** for real commercial LLM provider credentials / live remote Theorem server (not provisioned in this isolated Sprite). |
| **GWB-MM-T04 — Machine consequences** | **Automated native leg PASSED** | Executed in mounted GPUI (`gwb_mm_t04_machine_card_move_is_layout_only_and_future_default_preserves_running_binding`) across two real `LocalTheoremServer` environments (`Studio Mac mini` and `Cloud Runner`). Verified moving computer card is layout-only (`active_environment` & active run unchanged), `"Use this computer for future runs"` routes newly admitted work to `Cloud Runner` while existing active run retains `Studio Mac mini`. | Live remote multi-machine Tailscale/Fly control plane and human prediction probes (`T07`) remain separate. |
| **GWB-MM-T05 — Identity and lifetime** | **Automated native leg PASSED** | Executed in mounted GPUI (`gwb_mm_t05_cross_canvas_result_placement_removal_and_view_closure_preserve_identity_and_lifetime`) and standalone contract test. Verified placing `250 USD` canonical result on `"Summary canvas"`, clicking `"Remove from this canvas"`, and closing canvas view preserve canonical `ResultId` on disk, keep canvas 1 intact (`dispatch_count == 1`), and never stop/freeze a concurrent running Theorem agent turn. | Human lifetime prediction probes assessed under `GWB-MM-T07`. |
| **GWB-MM-T06 — Context and access** | **Automated native leg PASSED** | Executed in mounted GPUI (`gwb_mm_t06_context_switches_keyboard_access_composer_growth_and_no_occlusion`). Verified `⇧⌘G` keyboard entry, `Plan`/`Operate`/`History` and `Compact`/`Full` switches retaining a 6-line unsent draft and recipient with zero accidental dispatch, and measured GPUI `Bounds<Pixels>` at both `1280×820` and resized `960×640` proving `canvas_bounds.bottom() <= composer_bounds.top()` (zero composer occlusion). | Full screen-reader assistive-tech pass on macOS VoiceOver remains unassessed on Linux. |
| **GWB-MM-T07 — Human predictions and transfer** | **`human_not_assessed`** | Participant protocol prepared in `PARTICIPANT-PROTOCOL.md` covering all 8 essential prediction probes, natural pass, and adjacent transfer task. | **Required separate human participant gate** (`GWB-GATE-011`, `GWB-AT-DES-014`). No agent self-review substitutes for unfamiliar human participants. |
| **GWB-MM-T08 — Unfamiliar extension** | **Public library contract leg PASSED; human developer/user leg `human_not_assessed`** | Executed `independent_consumer.rs` (`gwb_mm_t08_independent_consumer_registers_custom_domain_and_truthful_unsupported_kind`) using ONLY `gpui-graph-workbench`'s public API and an empty `OperationRegistry` (zero core edits) to register custom domain type `acme.thermal.celsius_to_kelvin` + truthful `Unsupported` `acme.thermal.cloud_cfd_solver`. | **Required separate independent developer & unfamiliar user gate** (`EXT-010`, `PKG-003`, `DEM-005`). |

---

## 4. Additive Requirement Coverage (`GWB-MM-001` through `GWB-MM-008`)

| Requirement ID | Status | Primary Source / Verification Anchors |
| --- | --- | --- |
| `GWB-MM-001` | Implemented & automated UI verified (human leg `human_not_assessed`) | `graph_workbench_view.rs`, `composer.rs`, `devices_view.rs`, `gpui-graph-workbench/src/types.rs` |
| `GWB-MM-002` | Implemented & automated native verified (`T01`) | `controller.rs`, `graph_workbench_view.rs`, `tests/graph_workbench_ui.rs` (`T01`), `platinum-acceptance-driver` |
| `GWB-MM-003` | Implemented & automated native verified (`T01`, `T02`, `T04`) | `RelationshipKind`, GPU bezier wires + `"Uses this result"` pills, `T01`/`T02`/`T04` |
| `GWB-MM-004` | Implemented & automated native verified (`T01`, `T03`, `T04`) | Two-phase `Pending`→`Completed`, `SteeringStage` (`PendingDelivery`/`AcceptedQueued`/`Applied`/`ReflectedInResult`/`Rejected`), `"Use this computer for future runs"` |
| `GWB-MM-005` | Implemented & automated native verified (`T02`, `T03`) | Local `gwb-connection-refusal`, `gwb-step-blocker`, `gwb-execution-refusal`, `gwb-composer-steering-error` with retained drafts/cards and reachable recovery |
| `GWB-MM-006` | Implemented & automated native verified (`T01`, `T05`) | Separated `objects.json`/`canvases.json`/`executions.json`, `ResultFreshness::Stale`, `"Remove from this canvas"`, view-only `"Close canvas"`, zero reopen redispatch |
| `GWB-MM-007` | Implemented & automated native verified (`T03`, `T06`) | `Plan`/`Operate`/`History`, `Compact`/`Full` continuity, `⇧⌘G`, keyboard connect controls, measured zero composer occlusion |
| `GWB-MM-008` | Protocol authored; human acceptance **`human_not_assessed`** | `PARTICIPANT-PROTOCOL.md` + preserved `GWB-GATE-011`/`AT-DES-014`/`EXT-010`/`DEM-005` gates |

---

## 5. Inherited `GWB-1.0` Obligations & Blocked Hardware/Authority Gates

- **Original `GWB-1.0` Package (126 requirements, 34 executable cases, 45 supplemental scenarios, 18 residual gates)**: Preserved in `SPEC-RECONCILIATION.md`; **blocked** for clause-by-clause certification until the missing 4-file archive (`SPEC-GPUI-GRAPH-WORKBENCH-1.0.md` etc.) is restored.
- **Apple / macOS Native Hardware & Packaging**: **Blocked / unassessed on Linux Sprite** — macOS Metal GPU rendering, macOS Login Keychain (`security` CLI), VoiceOver accessibility audit, codesigning/notarization, and `tests/ui.rs:5087` macOS `cmd-n` keystroke string must be run on macOS hardware.
- **Live Commercial LLM / External Provider**: **Blocked** — Task B (`GWB-MM-T03`) is verified end-to-end against Theorem's real wire contract via loopback `LocalTheoremServer`, not against a live paid commercial model provider.
- **Optional Image Witness**: **Not adopted/implemented** — intentionally deferred pending explicit product decision (per Amendment §3, this is a separate scope proposal and must not derail or muddy core contracts).

---

## 6. Reversible Engineering Decisions & Open Product Questions

### Reversible Engineering Decisions Recorded
1. **Standalone crate boundary**: Created `apps/platinum-desktop/crates/gpui-graph-workbench/` with zero Theorem/GPUI dependencies so independent consumers (`GWB-MM-T08`) can adopt it without pulling Platinum host internals.
2. **Three-file atomic owner persistence**: Separated durable workbench data into `objects.json`, `canvases.json`, and `executions.json` under `<profile_dir>/workbench/` so canonical objects, spatial placements, and execution/result receipts keep independent lifetimes (`DOD-002`).
3. **Exact minor-unit currency arithmetic**: Stored amounts in `i64` minor units (cents) with validated 3-letter `CurrencyCode` to prevent floating-point drift on financial estimates.
4. **Shared `ComposerView` across Thread & Workbench**: Hoisted `ComposerView` into `WorkbenchView` and added surface-aware steering draft/target isolation (`workbench_steering_target` + `workbench_steering_drafts`) so collapsing/reopening or switching views never recreates the composer or loses unsent steering drafts.

### Open Product Decisions for Review
1. **Optional Image Witness scope**: Should Platinum adopt the proposed native image journey (`import -> deterministic transform -> real provider image edit`) as a follow-up PR?
2. **Space taxonomy integration**: Free canvases work out of the box with optional `SpaceId`; should Platinum Spaces map 1:1 to Theorem `ProjectId`s or maintain a distinct Space entity when Spaces are added?
3. **Cross-platform shortcut test**: Should `tests/ui.rs:5087` normalize `cmd-n` vs `super-n` on Linux (`#[cfg(target_os = "macos")]`), or keep Linux shortcut assertions separate?

---

## 7. `/Ub` Mode Action Log

1. **S0 Discovery & Source Preservation** (`28ab62e`): Inspected branches, origin/main, Theorem server `theorem_agent_stream.rs`, and `platinum-desktop`; preserved all 4 supplied source texts with original SHA-256 provenance, reconciled specs, flagged missing `GWB-1.0` archive, and wrote `PARTICIPANT-PROTOCOL.md`.
2. **Core Library & Owner Seam (TDD First Make it Work → Make it Right)** (`21aa0a4`): Built standalone `gpui-graph-workbench` crate + 6 contract/independent-consumer tests + exact Theorem `CHAT.MESSAGE.INBOUND` / `CHAT.MESSAGE.DELIVERED` steering seam across `platinum-core` and `platinum-theorem`. Refactored clippy `result_large_err` (boxed refusals) and `too_many_arguments` (`ValidationContext`).
3. **Native GPUI Integration** (`5662b4e`): Wired `WorkbenchOwner`, `ActiveSurface::Workbench`, `OpenWorkbench` (`⇧⌘G`), `GraphWorkbenchView`, shared `ComposerView` steering mode, and refined `DevicesView` future-run clarity; verified native Linux Vulkan `llvmpipe` window launch (`--verify-window`).
4. **Acceptance Driver Extension** (`0ce6174`): Extended `platinum-acceptance-driver` with `graph_workbench_cold_start`, `graph_workbench_steering`, real disk snapshot oracle (`workbench.disk_snapshot`), and `steering.owner_read`; verified via live JSON-RPC E2E run.
5. **Mounted GPUI Verification, Visual Inspection & Polish** (`daf3d6a`): Authored mounted GPUI integration suite `graph_workbench_ui.rs` (`T01`–`T06`) and WGPU offscreen capture harness `workbench_screenshots.rs`. Fixed 3 real defects caught during test & visual inspection:
   - Fixed `ComposerView` observer race condition where selecting a steering target and immediately typing could wipe the freshly typed steering draft on effect flush.
   - Mapped `WorkbenchError::StepBlocked` into local `ExecutionRefusal` banners.
   - Fixed card overlap (`Budget` colliding with `Total`), widened column gutters to `350px` (`104px` wire gutters) so `"Uses this result"` pills never clip, added flex-wrap on dependency rows, hid redundant port-connect chips once connected, and replaced raw `res-<uuid>` strings with human-readable producer result labels.
6. **Final Verification & Ledger** (this commit): Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo tree` invariants, full crate test runs, live `platinum-acceptance-driver` E2E, and recorded exact truthful evidence boundaries.
