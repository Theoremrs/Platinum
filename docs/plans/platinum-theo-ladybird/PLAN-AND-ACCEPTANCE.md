# Implementation Plan & Acceptance Matrix (`PTL-AT-01`–`PTL-AT-20`)

Companion to [SPEC-PLATINUM-THEO-LADYBIRD-1.0.md](SPEC-PLATINUM-THEO-LADYBIRD-1.0.md) and [TECHNICAL-REQUIREMENTS.md](TECHNICAL-REQUIREMENTS.md).

---

## 1. Vertical Slice Plan & Checkpoint Strategy

Each slice is implemented end-to-end (domain contracts -> real backend/runtime -> Theorem owner -> mounted GPUI integration -> executable ATDD/property/failure tests) and committed in a clean checkpoint:

- **Checkpoint 0 (Spec & Plan):** Repo-grounded specification, technical requirements, acceptance matrix, and baseline verification ledger under `docs/plans/platinum-theo-ladybird/`.
- **Checkpoint 1 (`platinum-core` Domain & Property Invariants):**
  - `identity.rs`, `browser.rs`, `theo_presence.rs`, `xanadu.rs` reusing `crates/theo`, `crates/presence`, `crates/companion`.
  - Unit + `proptest` property tests covering identity isolation, generation/epoch fencing, multi-reader frame lease exclusion, Watch/Pair/Drive takeover, overlapping activity arbitration, Luau/PsychoScript catalog revision fallback, and quiet-presence anti-grind invariants.
- **Checkpoint 2 (`platinum-ladybird` Real Multi-Process Browser + Real macOS Metal IOSurface Bridge):**
  - Real `LadybirdSupervisor` driving `/Applications/Ladybird.app/Contents/MacOS/ladybird-driver` (`2026.49.1`) over W3C WebDriver + BiDi with isolated profiles, DOM/JS/form state, input/IME/selection/clipboard/a11y forwarding, crash kill/relaunch recovery, and measured frame capture.
  - Real macOS `MetalIosurfaceBridge` (`IOSurface` + `CVPixelBuffer` + `CVMetalTextureCache` + generalized BGRA Metal shader + `MTLCommandBuffer` completion-handler lease release) with native Apple Metal GPU verification tests + Linux/non-macOS platform-neutral contract guards.
- **Checkpoint 3 (`platinum-theo` Sandboxed Programmable Forms Runtime + Anchored Rune Seam):**
  - Sandboxed JS/PsychoScript-compatible functional instrument runtime with instruction/time/memory/host-command budgets, capability gates emitting receipts, hot-state migration (`saveHotState`/`loadHotState`), deterministic replay, failed-revision fallback, lossless `.luau` legacy preservation, and anchored Rune host bridge protocol.
  - Authored functional instrument fixture (`dependency-evidence-compare` — absent from any Rust enum) driving real Theorem owner operations + overlapping `boombox`/`camera` activity lifecycle tests.
- **Checkpoint 4 (`platinum-theorem` Canonical Owner Endpoints + `LocalTheoremServer`):**
  - Extend `TheoremResourcesClient` and `LocalTheoremServer` with real HTTP routes: `/api/resources/v1/keep`, `/api/resources/v1/objects`, `/api/resources/v1/objects/{id}`, `/api/agents/v1/{agent_id}/figure-expression`, `/api/xanadu/v1/{annotations,selectors/resolve,placements}`, `/api/responsibilities/v1/{,/{id}/source-change,/{id}/publish}` with revision fencing, denial/disconnect fault injection, and owner receipts.
- **Checkpoint 5 (`platinum-desktop` Opt-in `ladybird-presence` Mounted GPUI Views + Integrated Witness + Packaging Verification):**
  - Keep default `platinum-desktop` 100% browser-free (`cargo tree --locked -p platinum-desktop --edges normal` + `./scripts/bundle-macos.sh --dev-adhoc`).
  - Add opt-in `ladybird-presence` feature wiring `BrowserWorkbenchView` and `TheoCompanionPanel` into `WorkbenchView` with Pass 4 subdued styling (no colored left rails, scoped oxblood decision & gold Keep registers, collapsed/expandable receipts, reduced motion, accessible labels).
  - Execute mounted GPUI ATDD (`PTL-AT-01`..`PTL-AT-20`), real live multi-process Ladybird tests, real Metal GPU IOSurface tests, Retina Metal offscreen screenshots, and update `VERIFICATION-LEDGER.md`.

---

## 2. Executable Acceptance Matrix (`PTL-AT-01`–`PTL-AT-20`)

Evidence tiers are strictly separated (`VER-001`, `VER-003`):
- `unit_property`: deterministic Rust domain + `proptest` invariant tests.
- `real_gpu_metal`: real Apple Metal GPU shader + `IOSurface` + `CVPixelBuffer` + `CVMetalTextureCache` pixel readback & GPU completion fence on macOS.
- `real_native_process`: real child `/Applications/Ladybird.app/Contents/MacOS/ladybird-driver` (`2026.49.1`) multi-process browser navigation, DOM/JS, a11y, frame capture, and `SIGKILL` crash/relaunch.
- `real_owner_http`: real loopback `LocalTheoremServer` Axum HTTP owner endpoints with independent readback, revision CAS, and disconnect/denial failure paths.
- `mounted_gpui`: real mounted `WorkbenchView` inside GPUI headless/Metal window (`#[gpui_kit::test]` + Retina Metal offscreen screenshot).
- `packaging`: `cargo tree --locked -p platinum-desktop --edges normal` browser-free check + `./scripts/bundle-macos.sh --dev-adhoc`.

| ID | Slice | Technical Reqs | Observable Obligation | Evidence Tier(s) |
| --- | --- | --- | --- | --- |
| `PTL-AT-01` | Base | `TR-PTL-01`, `TR-PTL-02` | Default `platinum-desktop` build & macOS bundle remain 100% browser-free (zero `ladybird`/`servo`/`gstreamer`/`rune`/`axum`), all existing Pass 4 tests stay green | `packaging`, `mounted_gpui` |
| `PTL-AT-02` | A | `TR-PTL-06`, `TR-PTL-07`, `TR-PTL-09` | Real macOS `IOSurface` + `CVPixelBuffer` + Apple Metal GPU shader renders `BGRA8Premultiplied` & `BGRA8Straight` with exact R/G/B/A channels, `TopDown` (Ladybird) AND `BottomUp` (Servo compat) orientation, rounded-corner clipping, 2x scale, and truthful copy telemetry | `real_gpu_metal` |
| `PTL-AT-03` | A | `TR-PTL-08` | Stale `view_generation` / `process_generation` / `resize_generation` frames are rejected; `FrameLeasePool` blocks producer overwrite while readers are active and releases only after Metal command-buffer GPU completion | `real_gpu_metal`, `unit_property` |
| `PTL-AT-04` | A | `TR-PTL-10` | Real multi-process Ladybird `2026.49.1` opens local fixture page, imports rendered frame into macOS `IOSurface`, forwards pointer click, keyboard/IME commit, text selection, viewport resize, and queries W3C `computedrole`/`computedlabel` accessibility | `real_native_process`, `real_gpu_metal`, `mounted_gpui` |
| `PTL-AT-05` | A | `TR-PTL-11`, `TR-PTL-12` | Watch/Pair/Drive (`AgentDrive`/`Pair`/`HumanDrive`) co-browse: Theo observes page, telegraphs intent, executes one safe action; human input immediately advances `control_generation`, rejects stale agent dispatch, lets in-flight atomic effect report honestly without implying rollback, and requires fresh observation to resume | `real_native_process`, `mounted_gpui`, `unit_property` |
| `PTL-AT-06` | A | `TR-PTL-14` | `Keep` captures real selected Ladybird passage with provenance into canonical Theorem `/api/resources/v1/keep`, independently resolves & opens the returned `TypedResourceRef` + receipt; owner 403 denial and disconnect return explicit failure/uncertain states (never fake success) | `real_native_process`, `real_owner_http`, `mounted_gpui` |
| `PTL-AT-07` | B | `TR-PTL-16` | Newly authored functional form (`dependency-evidence-compare`, absent from shipped Rust enum) loads at runtime without rebuilding, mounts interactive user controls (claim link selection, weight parameter, editable evidence note), and dispatches real capability-gated Theorem owner operations with receipts | `real_owner_http`, `mounted_gpui` |
| `PTL-AT-08` | B | `TR-PTL-17`, `TR-PTL-18` | Hot-revising the authored form migrates hot state (`saveHotState`/`loadHotState`), persists exact source + revision in `revisions.json`, preserves legacy `.luau` revisions losslessly, and deterministically reproduces traces across JSON replay | `unit_property`, `mounted_gpui` |
| `PTL-AT-09` | B | `TR-PTL-05`, `TR-PTL-18` | Malformed syntax, runaway infinite loop (step/time budget), command/memory budget exhaustion, or unauthorized capability call (`fs`/`net`/`credentials`) is rejected while preserving last-good active revision; stale callbacks after revision/epoch change are dropped | `unit_property` |
| `PTL-AT-10` | B | `TR-PTL-19` | Overlapping activities: background `boombox` audio stays alive while brief `camera`/capture takes priority and returns to still-running `boombox` when capture completes; unmetered/unavailable capture/audio reports honest status without fake amplitude or fake success | `unit_property`, `mounted_gpui` |
| `PTL-AT-11` | C | `TR-PTL-13` | Move the SAME live Ladybird page from docked pane to detached native presentation without reload: stateful local fixture preserves mutated JS counter, edited form input, active selection, and history; enforces single input lease; adds read-only mirror with independent reader lease and zero conflicting resizes | `real_native_process`, `mounted_gpui` |
| `PTL-AT-12` | C | `TR-PTL-20` | Open the SAME canonical Theorem object in Theo and GPUI, edit through authoritative owner with optimistic revision CAS, read back identical state in both views, and retain/recover unsaved local drafts explicitly across collapse/reopen/restart | `real_owner_http`, `mounted_gpui` |
| `PTL-AT-13` | C | `TR-PTL-03`, `TR-PTL-04` | Second view binds to same `AgentId`/`RunId` (no duplicate agent/run/doc across collapse/reopen/restart); explicit `spawn_agent` creates a distinct `AgentId`; switching `ModelId` preserves `AgentId` and accepted `FigureExpressionRecord` on Theorem owner | `real_owner_http`, `unit_property` |
| `PTL-AT-14` | C | `TR-PTL-15`, `TR-PTL-18` | Real Ladybird process death (`SIGKILL` on live child) and authored script crash/panic isolate cleanly: workspace, durable Theorem objects, and unsaved drafts survive intact; stale frames/actions are rejected; browser relaunches cleanly | `real_native_process`, `mounted_gpui` |
| `PTL-AT-15` | D | `TR-PTL-21` | Xanadu shared attention: Theo points to a passage by stable identity + pinned revision + selector + page generation (`Resolved` vs `StaleGeneration`) and posts an attributable concurrent `XanaduFinding` via `/api/xanadu/v1/annotations` while user continues typing in composer (zero global conversation lock) | `real_owner_http`, `mounted_gpui` |
| `PTL-AT-16` | D | `TR-PTL-22` | Maintained responsibility: explicit user request creates canonical `MaintainedResponsibility` on `/api/responsibilities/v1`; mutating watched source while all views are closed triggers owner-fenced publication (stale generation rejected) surfaced on reopen | `real_owner_http`, `mounted_gpui` |
| `PTL-AT-17` | D | `TR-PTL-22` | Quiet non-grinding presence: passive observations record `PermissionedObservation` without triggering automatic model calls or unsolicited interventions; `InferredProcedure`, `DelegationOffer`, and `AcceptedResponsibility` remain distinct | `unit_property` |
| `PTL-AT-18` | All | `TR-PTL-01`–`22` | **Integrated Product Witness:** single end-to-end test chaining dependency research in real Ladybird -> Xanadu pointer -> human takeover -> Keep to Theorem -> newly authored comparison/note instrument -> shared edit in GPUI -> pane-to-detached move -> collapse/reopen -> closed-view source change -> genuine responsibility update | `real_native_process`, `real_owner_http`, `mounted_gpui` |
| `PTL-AT-19` | Visual | `TR-PTL-12` | Retina Metal offscreen screenshots of mounted `WorkbenchView` (`ladybird-presence`) showing live Ladybird page, subdued anchored Theo presence + authored instrument, Watch/Pair/Drive bar, oxblood/gold registers, collapsed/expanded receipt, zero raw JSON, zero colored left rails | `real_gpu_metal`, `mounted_gpui` |
| `PTL-AT-20` | Security/Prop | `TR-PTL-03`, `TR-PTL-05`, `TR-PTL-08`, `TR-PTL-11` | Randomized `proptest` property suite over frame/input epoch races, multi-reader lease refcounts, capability/origin isolation, and revision/generation monotonicity | `unit_property` |
