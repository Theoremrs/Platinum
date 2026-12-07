# Technical Requirements — Platinum Ladybird + Programmable Theo (`TR-PTL-*`)

Companion to [SPEC-PLATINUM-THEO-LADYBIRD-1.0.md](SPEC-PLATINUM-THEO-LADYBIRD-1.0.md). Every requirement maps to an owning crate/module, concrete invariant, failure/resource bound, and executable verification method (`REQ-001`, `DOD-001`–`DOD-008`).

---

## 1. Data & Ownership Map (`DOD-001`–`DOD-008`)

| Data Domain | Owner | Lifetime | Growth / Bound | Mutation Path | Consumers |
| --- | --- | --- | --- | --- | --- |
| Canonical identities & `FigureExpressionRecord` | Theorem owner (`/api/agents/v1/{id}/figure-expression`), projected in `platinum-core::identity` | Durable across model/run/renderer changes | Bounded per tenant/agent | Owner `PUT` with `(TenantId, AgentId)` | Theo presence, GPUI workbench, Rune adapter |
| Browser frame slots & leases | `platinum-core::browser::FrameLeasePool` + `platinum-ladybird::surface_macos::MetalIosurfaceBridge` | Per live page; cleared on page close/crash | Fixed ring (`<= 4` active slots per page) | Producer acquire -> write -> commit; readers acquire -> GPU completion release | GPUI browser viewport, read-only mirror |
| Live Ladybird sessions & pages | `platinum-ladybird::driver::LadybirdSupervisor` | Multi-process child (`ladybird-driver` + helpers) | Bounded (`<= 16` pages per session) | W3C WebDriver + BiDi commands fenced by `(session, page, nav_gen, control_gen, resize_gen)` | `DesktopController`, `BrowserWorkbenchView`, `TheoCompanionPanel` |
| Co-browse mode, input lease & telegraphed intents | `platinum-core::browser::CoBrowseCoordinator` | Per `BrowserPageId` | Bounded intent/receipt history (`<= 128` entries) | Explicit mode switch, human input interrupt, fenced agent dispatch, owner receipt commit | `BrowserWorkbenchView`, `TheoCompanionPanel` |
| Authored forms/behaviors & revisions | `platinum-core::theo_presence::AuthoredFormCatalog` (disk-backed `forms/<name>/<rev>.{js,luau}` + `revisions.json`) | Durable across restarts | Bounded (`<= 64` active forms, `<= 128` revisions/form, source `<= 256 KiB`) | `author_revision()` with sandbox validation + atomic write; failed revision preserves last-good | `platinum-theo::runtime`, `TheoCompanionPanel`, Rune bridge |
| Capability signals | `platinum-core::theo_presence::SignalRegistry` | Process session | Bounded (`<= 256` signals), per-signal TTL expiration | Owner-namespaced `register`/`set`; expired values read `None` | Authored forms, `companion::Companion` |
| Activity arbitration | `crates/presence::Presence` + `crates/companion::Companion` | Process session | Fixed `LIVE = 64`, `ENDED = 256` | Monotonic `(generation, revision)` updates | Theo face & active instrument selector |
| Shared objects, Xanadu pointers/findings & responsibilities | Canonical Theorem HTTP owners (`/api/resources/v1`, `/api/xanadu/v1`, `/api/responsibilities/v1`), projected in `platinum-core::xanadu` | Durable on Theorem server | Bounded local projection cache (`<= 512` items) | Optimistic revision CAS / owner-fenced publication | `DesktopController`, `TheoCompanionPanel`, `ThreadWorkspaceView` |

---

## 2. Normative Technical Requirements

### Packaging & Isolation
- **`TR-PTL-01` (Browser-Free Default Build):** `cargo tree --locked -p platinum-desktop --edges normal` (default features) MUST contain zero references to `ladybird`, `servo`, `gstreamer`, `rune`, `platinum-ladybird`, `platinum-theo`, or `axum`. `./scripts/bundle-macos.sh --dev-adhoc` MUST remain green.
- **`TR-PTL-02` (Opt-in Feature Isolation):** Ladybird and Theo workbench integration MUST live in isolated crates (`platinum-ladybird`, `platinum-theo`) wired into `platinum-desktop` strictly behind opt-in Cargo features (`ladybird-presence`).

### Identity & Authority
- **`TR-PTL-03` (Six-Way Identity Separation):** `AgentId`, `ProgramId`/`ProgramRevision`/`ProgramRuntimeId`, `TypedResourceRef`/`ObjectRevision`/`ContentSelector`, `PresentationId`/`PlacementId`, `BrowserSessionId`/`BrowserPageId`/`BrowserPartitionId`/`NavigationGeneration`/`ResizeGeneration`/`ProcessGeneration`, and `InputLease`/`ControlGeneration` MUST be distinct domain newtypes (`DOD-005`).
- **`TR-PTL-04` (Stable Agent & Expression Across Model/View Changes):** Opening a second presentation view MUST bind to the existing `AgentId`/`RunId` without duplicating either; explicit `spawn_agent` MUST allocate a distinct `AgentId`. Changing `ModelId` MUST NOT reset `AgentId` or persisted `FigureExpressionRecord`.
- **`TR-PTL-05` (Ref != Authority & Security Boundary):** A `TypedResourceRef` grants no permission. Web pages and authored Theo scripts MUST have zero direct access to host filesystem, shell, credentials, host network, or Theorem endpoints. Every privileged effect MUST pass through an explicit capability/permission gate, enforce aggregate budgets (wall time, VM steps/memory, frame count, host commands), and emit a verifiable receipt.

### Ladybird Contract 1 — Frame Import
- **`TR-PTL-06` (Explicit Frame Metadata & Bounded Formats):** `FrameSurfaceDescriptor` MUST carry pixel format (`Bgra8Premultiplied`, `Bgra8Straight`, `Nv12BiPlanar`), alpha mode, orientation (`TopDown` | `BottomUp`), color space (`Srgb` | `DisplayP3`), physical dimensions, device scale, and `(view_generation, process_generation, resize_generation)`. Unsupported formats or zero/oversized dimensions MUST fail explicitly.
- **`TR-PTL-07` (macOS IOSurface + Metal GPU Correctness):** On macOS, `MetalIosurfaceBridge` MUST allocate real `IOSurface`-backed `CVPixelBuffer` frames, sample them via `CVMetalTextureCache` on real Apple Metal GPU, and verify exact R/G/B/A channel order (no R/B swap), explicit `TopDown` vs `BottomUp` orientation (keeping bottom-up Servo compatibility while rendering top-down Ladybird upright), premultiplied/straight alpha blending, rounded-corner clipping, and 1x/2x scale handling.
- **`TR-PTL-08` (Stale-Frame Rejection & GPU-Completion Lease Release):** Frames whose `view_generation`, `process_generation`, or `resize_generation` trail the current presentation generation MUST be rejected. `FrameLeasePool` MUST refuse producer overwrite while `active_readers > 0`, and release reader leases only when Metal's `MTLCommandBuffer` completion handler fires. Multi-reader mirrors MUST each hold and release an independent lease.
- **`TR-PTL-09` (Honest Copy Telemetry & Platform Split):** Every imported frame MUST report exact `cpu_copies`, `gpu_copies`, `bytes_transferred`, and `decode_us`. Non-macOS targets MUST compile platform-neutral contracts and return `SurfaceBridgeError::UnsupportedPlatform` for IOSurface requests (never mock IOSurface on Linux).

### Ladybird Contract 2 — Interaction & Co-Browse
- **`TR-PTL-10` (Real Native Input, IME, Selection & Accessibility):** Mounted browser surfaces MUST forward pointer, keyboard, wheel, focus, marked/committed IME text, selection/clipboard, viewport resize, and W3C/native accessibility queries (`computedrole`, `computedlabel`, bounding rect, text selection) to the live Ladybird page.
- **`TR-PTL-11` (Watch/Pair/Drive Co-Browse & Immediate Human Takeover):** `CoBrowseMode` MUST map Watch/Pair/Drive to `AgentDrive`/`Pair`/`HumanDrive`. Agent actions MUST emit a `TelegraphedIntent` before dispatch and revalidate `(target, navigation_generation, control_generation, resize_generation)` at dispatch. Any human input MUST immediately increment `control_generation`, acquire `InputLease`, and reject all queued/stale agent dispatches; any already in-flight atomic effect MUST report its real outcome without implying rollback. Resuming agent control requires a fresh observation.
- **`TR-PTL-12` (Approval, Receipts & Subdued UI):** Gated browser/Theo effects MUST require explicit approval. Receipts MUST render collapsed/expandable with zero raw JSON on user surfaces. Reduced motion, accessible labels, focus return, and click-through MUST be preserved without colored left rails.

### Ladybird Contract 3 — Object Binding & Continuity
- **`TR-PTL-13` (Stateful Pane-to-Detached & Mirror Continuity):** Moving a live `BrowserPageId` from docked pane to detached presentation MUST preserve the exact live Ladybird page (verified via stateful local fixture: mutated JS counter, edited form input value, active text selection, history entry—not URL equivalence). Only the canonical presentation may resize; a read-only mirror MUST NOT send conflicting resizes.
- **`TR-PTL-14` (Canonical Keep Provenance & Honest Failure):** `Keep` MUST send captured selection/page provenance to Theorem's canonical ingestion endpoint (`/api/resources/v1/keep`) and return an independently resolvable `TypedResourceRef` + receipt. Owner denial (403) or disconnect/timeout MUST surface explicit refused/uncertain state and never fabricate a local saved resource.
- **`TR-PTL-15` (Process Crash Isolation & Relaunch):** Killing the real Ladybird driver/renderer process MUST NOT crash Platinum, lose workspace state, or corrupt Theorem objects/drafts; Platinum MUST detect the crash, advance `process_generation`, reject stale frames/actions, and cleanly relaunch a fresh isolated session on request.

### Programmable Theo & Authored Instruments
- **`TR-PTL-16` (Open Functional Forms Beyond Shipped Enum):** `platinum-theo` MUST execute newly authored interactive instruments (e.g., `dependency-evidence-compare`) absent from any compiled Rust enum, loaded and hot-revised from disk or API without rebuilding the binary. Controls declared by the authored form MUST invoke real capability-gated Theorem owner operations and return receipts.
- **`TR-PTL-17` (Luau Legacy Preservation & PsychoScript/JS Compatibility):** `AuthoredFormCatalog` MUST persist exact source, `ProgramRevision`, author, `FormRuntimeKind` (`PsychoScriptJs`, `LuauLegacy`, `DeclarativeInstrument`), and outcome in `revisions.json`. Legacy `.luau` sources, revision history, and replay captures MUST be preserved losslessly with explicit migration metadata—never silently overwritten or dropped.
- **`TR-PTL-18` (Sandbox Safety, Fallback, Epoch Fencing & Replay):** Malformed syntax, infinite loops (step/time budget exceeded), memory/command budget exhaustion, or unauthorized capability calls MUST be rejected atomically while preserving the last-good running revision and hot state (`saveHotState`/`loadHotState`). Callbacks arriving after a revision or epoch change MUST be dropped. Deterministic replay captures MUST reproduce identical frame/command traces across JSON round-trips.
- **`TR-PTL-19` (Overlapping Activities & Honest Capability Signals):** `presence::Presence` MUST keep background `boombox` audio active while a brief `camera`/capture activity takes foreground priority and restore `boombox` when capture ends. Unmetered/unavailable hardware (camera/microphone/audio) MUST report honest capability status and never fabricate fake amplitude or capture success.

### Shared Object Continuity, Xanadu & Maintained Responsibilities
- **`TR-PTL-20` (Shared Editable Object & Draft Recovery):** Opening the same `TypedResourceRef` in Theo and GPUI MUST read/write through Theorem's canonical object owner with optimistic revision fencing. Unsaved local edits MUST survive collapse/reopen/restart via explicit checkpoint/adopt recovery without duplicating documents or silently clobbering concurrent owner revisions.
- **`TR-PTL-21` (Xanadu Concurrent Shared Attention):** Theo MUST be able to target a passage/contribution via `XanaduPointer { resource, pinned_revision, selector, page_generation, resolution_status }` and post an attributable concurrent `XanaduFinding` via `/api/xanadu/v1/annotations` while the user continues typing in the thread composer (zero global conversation lock).
- **`TR-PTL-22` (Maintained Responsibility & Quiet Presence):** Explicit user request to keep research current MUST register a canonical `MaintainedResponsibility` on `/api/responsibilities/v1` with lifecycle generation, watched source basis, and deterministic/semantic method record. Mutating the watched source while all views are closed MUST trigger owner-fenced publication (rejecting stale input/responsibility generations) visible on reopen. Passive observations MUST remain quiet without mandatory tasks or unsolicited model calls.

---

## 3. Generalized Optional `gpui-pre-apple 0.3.15` BGRA/IOSurface Patch Note

Legacy `vendor/gpui-pre-apple/THEOREM-PATCH.md` (`0.3.9`) hard-coded OpenGL bottom-up row flip (`1.0 - v`) and premultiplied-to-straight unpremultiply for every `32BGRA` `CVPixelBuffer`. For `gpui-pre 0.3.15` / `gpui-pre-apple 0.3.15`:
- Default `apps/platinum-desktop` uses unmodified upstream `gpui-pre 0.3.15` / `gpui-pre-apple 0.3.15` so `Cargo.lock` and browser-free builds stay untouched.
- `platinum-ladybird::surface_macos` implements the **generalized** Metal shader (`surface_bgra_generalized_fragment`) taking explicit per-surface uniforms:
  - `flip_y: u32` (`0` = `TopDown` Ladybird/CoreGraphics/Metal, `1` = `BottomUp` Servo/OpenGL legacy compatibility),
  - `alpha_mode: u32` (`0` = `Premultiplied`, `1` = `Straight`),
  - `color_space: u32` (`0` = `Srgb`, `1` = `DisplayP3`),
  - `corner_radii: float4`, `bounds_size: float2`, `scale_factor: float`.
- This shader runs natively on Apple Metal in `platinum-ladybird` against real `IOSurface`/`CVPixelBuffer` textures via `CVMetalTextureCache`, preserving backward compatibility with both bottom-up Servo buffers and top-down Ladybird buffers without guessing orientation from pixel format.
