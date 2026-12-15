# SPEC-PLATINUM-THEO-LADYBIRD-1.0

**Title:** Ladybird Integration & Theo as a Programmable, Continuing Participant Across Surfaces  
**Status:** Authorized implementation specification (Pass 5 / Layer 2–3 bounded integration)  
**Date:** 2026-12-06  
**Branch:** `feat/platinum-theo-ladybird-presence`  
**Starting Baseline SHA:** `3647c343` (`feat/platinum-desktop-1.0` head; Pass 4 review fixes live in a separate worktree and are not touched here)  
**Companions:**
- [TECHNICAL-REQUIREMENTS.md](TECHNICAL-REQUIREMENTS.md)
- [PLAN-AND-ACCEPTANCE.md](PLAN-AND-ACCEPTANCE.md)
- [VERIFICATION-LEDGER.md](VERIFICATION-LEDGER.md)

---

## 1. Governing Product Direction

Platinum brings together four distinct, non-overlapping responsibilities without collapsing their ownership:

1. **GPUI Kit (`apps/platinum-desktop`)** draws Platinum's intensive native desktop workspace while keeping the default `platinum-desktop` package strictly browser-free (`cargo tree --locked -p platinum-desktop --edges normal` clean, `scripts/bundle-macos.sh` green).
2. **Ladybird (`platinum-ladybird`)** provides real, multi-process web page execution and browser state isolated from the host shell and Theorem authorities.
3. **Theo (`crates/theo`, `crates/presence`, `crates/companion`, `platinum-theo`, anchored Rune seam)** is a programmable, continuing participant across surfaces—never merely a mascot or fixed animation enum. Its body can become a genuinely useful functional instrument (camera, boombox, microphone, editable note, browser companion, interactive comparison/explanation instrument), and people or agents can author and revise new functional forms at runtime without rebuilding Platinum.
4. **Canonical Theorem Owners (`platinum-theorem` / Theorem `/api/chat/v1`, `/api/resources/v1`, `/api/agents/v1`, `/api/xanadu/v1`, `/api/responsibilities/v1`)** retain durable truth for agents, expressions, objects, receipts, Xanadu shared attention, and maintained responsibilities.

### Non-negotiable product invariants

- **Expression is not operational truth:** `succeeded`, `failed`, `running`, `pending_approval`, and `uncertain` derive strictly from canonical owner receipts, never from Theo's face animation or local widget state.
- **Overlapping activities:** Default recognizable face/motion persists; activity-specific forms may overlap under `presence::Presence` arbitration (e.g., audio playback keeps running in `boombox` while a brief `camera`/capture takes foreground priority, then automatically returns to still-running `boombox`).
- **Quiet, non-grinding presence:** Presence may be quiet, playful, exploratory, or accompanying without a mandatory task. Observations do not trigger automatic interventions or model calls. `PermissionedObservation`, `InferredProcedure`, `DelegationOffer`, and `AcceptedResponsibility` are distinct typed records.
- **No duplicate authorities:** Do not create parallel conversation, document, scheduler, annotation, tool, or type registries. Reuse AGPUI semantic role/action/receipt conventions and Theorem's versioned object/resource/Xanadu/responsibility contracts.
- **Subdued Pass 4 visual grammar:** Appear close to the relevant target, never as a second full-height dashboard. No colored left rails. Scoped oxblood decision register and gold `Keep` register where consistent with Platinum's semantic theme tokens; respect reduced motion, accessible controls, focus return, and click-through.

---

## 2. Verified Source Baselines & Reconciliation

All source revisions below were directly verified in this workspace on 2026-12-06:

| Component | Verified Source / Path | Verified Revision / Version | Disposition |
| --- | --- | --- | --- |
| Platinum worktree | `feat/platinum-theo-ladybird-presence` | `3647c343` | Stacked cleanly on `feat/platinum-desktop-1.0`; Pass 4 worktree untouched |
| Platinum Desktop (Layer 1) | `apps/platinum-desktop/` | GPUI Kit `=0.12.0` / `gpui-pre 0.3.15`, Rust `1.100.0` | Default build stays 100% browser-free; opt-in `ladybird-presence` feature integrates Slices A–D |
| Legacy GPUI BGRA patch | `vendor/gpui-pre/THEOREM-PATCH.md`, `vendor/gpui-pre-apple/THEOREM-PATCH.md` | `gpui-pre 0.3.9` (Servo/OpenGL bottom-up assumption) | Preserved untouched for legacy `frame`; generalized optional BGRA + explicit orientation/alpha/color-space contract built for `0.3.15` |
| Shared Theo core | `crates/theo`, `crates/presence`, `crates/companion` | Checked in at `3647c343` | Reused directly as renderer-neutral pure-Rust engines (zero external deps) |
| Theo Rune PR #28 | `origin/claude/theo-platinum-rebuild-feeebf` (`apps/theo-rune/*`) | `15820e4182ee31dc7e1ade20c6d0dd677597c88b` | Reused session-above-windows, versioned authored behavior catalog, namespaced expiring signals, replay, failed-revision fallback; preserved Luau legacy format + explicit PsychoScript/JS migration plan |
| Upstream Rune | `anomalyco/rune` (handoff ref) | `395c7d1c65661ad6eede51ba8ee27e04c6032ea9` (switched `rune-luau` -> `rune-psychoscript`) | Host contract kept language- & renderer-independent; `rune` git crate not cached locally on host (disk <9 GB free), so anchored Rune window IPC protocol + sandboxed JS/PsychoScript runtime are implemented cleanly while native `winit/wgpu` Rune window compilation is honestly recorded as an external cache/disk prerequisite |
| Ladybird installed runtime | `/Applications/Ladybird.app/Contents/MacOS/ladybird-driver` | `2026.49.1` (multi-process `ladybird`, `ladybird-hub`, `ladybird-render`, `ladybird-net`, `ladybird-gpu`, W3C WebDriver + BiDi) | Exercised LIVE on macOS for multi-process browser sessions, DOM/JS/form state, input, accessibility, crash isolation, and rendered frame import into real macOS `IOSurface` + Apple Metal GPU |
| Ladybird source snapshot | `LadybirdBrowser/ladybird` (handoff ref) | `d4c1e28834a5c7b3f66474850b30b1638f75d27d` | Hub/WebContent/Compositor process isolation preserved; direct C++ `HubServer.ipc` Mach-port `SharedImageBuffer` bridge scoped honestly as follow-up (blocked on host by missing `cmake` and <9 GB free disk) |
| Theorem figure identity | `/Users/travisgilbert/Code/Theorem` (`claude/native-first-surface`) | `34e848b39b1b057013613918f856e5006f83249a` (`figure_identity.rs`) | Replicated wire contract: `FigureExpressionState` keyed by `(tenant_slug, agent_id)`, independent of `ModelId` |
| Theorem Agent/Object 1.0 | `/Users/travisgilbert/Code/Theorem` (`codex/agent-object-model-1.0`) + handoff packet | Local `fc2f63455` (remote `437d7b3a5`) | Aligns Actor/Object/Responsibility lifecycle, input basis, deterministic-vs-semantic routing, owner-fenced publication (`AOM-001..034`) |
| Theorem Xanadu 1.0 | `/Users/travisgilbert/Code/Theorem` (`origin/feat/xanadu-1.0`) | `d7f4a96bdc1fc88b59ad3ca4b9210615e6bd7497` (`theorem_xanadu.rs`) | Aligns `/api/xanadu/v1/{annotations,selectors/resolve,placements,lineage}` routes, pinned revisions, selectors, concurrent contributions |

---

## 3. Canonical Identity & Authority Boundaries

Every state boundary separates these six orthogonal identities (`DOD-005`, `ARCH-002`):

1. **Canonical Agent Identity (`AgentId` + `TenantId`):** Stable across model switches (`ModelId`), runs (`RunId`), and renderers (GPUI, Rune, mobile, web). Accepted `FigureExpressionRecord` binds to `(TenantId, AgentId)`, never `ModelId`. Opening a second view never creates a second agent or run; explicit `spawn_agent` creates a new `AgentId`.
2. **Program Definition / Revision vs. Runtime Identity (`ProgramId`, `ProgramRevision`, `ProgramRuntimeId`):** Authored forms/behaviors version their exact source, runtime kind (`LuauLegacy`, `PsychoScriptJs`, `DeclarativeInstrument`), and hot-state schema. Every live invocation carries a monotonic `ProgramRuntimeId` and `Epoch` fencing callbacks.
3. **Object / Resource Reference vs. Authority (`TypedResourceRef`, `ObjectRevision`, `ContentSelector`):** A resource reference identifies content and optional pinned revision/selector, but confers zero access authority. Every read/mutation passes through canonical owner authorization and produces a typed receipt.
4. **Local Presentation / Window Identity (`PresentationId`, `PlacementId`, `FocusOwner`):** Native window handles, GPU textures, focus, and geometry stay strictly local. Collapsing, detaching, or reopening a presentation never destroys the backing agent, run, page, or object. Unsaved local drafts are checkpointed and adopted explicitly.
5. **Browser Session / Page / Partition / Generation (`BrowserSessionId`, `BrowserPageId`, `BrowserPartitionId`, `NavigationGeneration`, `ResizeGeneration`, `ProcessGeneration`):** A live page outlives pane-to-detached transitions without reload. Cross-origin and cross-profile storage remain isolated; page scripts and authored Theo scripts have zero direct access to Theorem, filesystem, credentials, or host network.
6. **Input Ownership / Lease (`InputLease` with `InputOwner`, `ControlGeneration`):** Exclusive input belongs to an individual page or PTY lease, never globally locking shared conversations or Xanadu concurrent contributions.

---

## 4. Ladybird Three Contracts

### Contract 1 — Frame Import (`LB-C1`)
- Platform-neutral `FrameSurfaceDescriptor` carrying explicit: `PixelFormat` (`Bgra8Premultiplied`, `Bgra8Straight`, `Nv12BiPlanar`), `AlphaMode`, `FrameOrientation` (`TopDown` | `BottomUp`), `ColorSpace` (`Srgb` | `DisplayP3`), `physical_width`, `physical_height`, `device_scale`, `view_generation`, `process_generation`, `resize_generation`, and `ProducerState` (`Writing` | `Ready`).
- Bounded SDR formats only; unknown formats fail explicitly.
- **Synchronization & lease discipline:** Surface retention is distinct from producer-write exclusion. `FrameLeasePool` tracks active reader count (`readers: usize`) and GPU completion fences; a slot cannot return to producer-write until every reader's GPU completion callback releases its lease.
- **Canonical viewport vs. read-only mirror:** Exactly one active presentation owns viewport resize (`CanonicalViewport`); read-only mirrors (`ReadOnlyMirror`) sample the same `FrameLease` without emitting conflicting resize commands.
- **Measured transfer telemetry:** Every frame records `cpu_copies`, `gpu_copies`, `bytes_transferred`, and `decode_us`. No unearned zero-copy claims.
- **Platform honesty:** macOS implements real `IOSurface` + `CVPixelBuffer` + `CVMetalTextureCache` + Metal shader sampling; Linux exposes the platform-neutral contract and explicitly refuses macOS `IOSurface` calls instead of mocking them.

### Contract 2 — Interaction & Co-Browse (`LB-C2`)
- Native browser view mounted in GPUI Platinum forwarding pointer, keyboard, wheel, focus, marked/committed IME text, selection/clipboard, viewport resize, and W3C/native accessibility queries (`role`, `label`, `bounds`, `selection`).
- Preserves Watch / Pair / Drive semantics mapped directly to `AgentDrive` / `Pair` / `HumanDrive` (`HANDOFF-COBROWSE-PRESENCE`).
- **Telegraphed intent & revalidation:** Before an agent dispatches an action, it emits a `TelegraphedIntent` naming target descriptor + concise present-tense intent. At dispatch time, the broker revalidates `target_id`, `navigation_generation`, `control_generation`, and `resize_generation`.
- **Human takeover:** Any human input immediately advances `control_generation`, takes the `InputLease`, and stops all subsequent agent dispatches. An in-flight atomic effect may finish and report its honest receipt; Platinum never implies rollback where none occurred. Resuming agent action requires a fresh observation under the new generation.
- **Approval & receipts:** Gated effects require explicit owner approval; receipts render collapsed/expandable with zero raw JSON on user routes.

### Contract 3 — Object Binding & Continuity (`LB-C3`)
- `BrowserSessionRecord` and `LivePageRecord` are independent of presentation and input lease.
- Moving a live page from docked pane to detached native presentation preserves the exact live Ladybird page handle (DOM/JS state, form input values, selection, scroll/history)—never reloading or substituting URL-only equivalence.
- `Keep` captures real selection/page content with provenance (`url`, `title`, `navigation_generation`, `selector`, `quote`, `captured_at`) directly to Theorem's canonical ingestion endpoint, returning an independently resolvable `TypedResourceRef` + receipt. Owner denial or disconnect returns an explicit error/uncertain state and never fakes success.
- Browser process crash (`ladybird-render` / `ladybird-driver` death) is isolated: workspace state, durable Theorem objects, and unsaved drafts remain intact and recoverable, with explicit relaunch recovery.

---

## 5. Programmable Theo, Continuity & Xanadu/Responsibility Slices

- **Slice A — Real Browser + Agent:** Mounted GPUI Platinum opening a real Ladybird page; Metal `IOSurface` channel/orientation/alpha/color/clip/scale/stale-frame/lease verification; human browsing/focus/IME/selection/a11y; anchored Theo bound to the same `AgentId`/`BrowserPageId`; observe → telegraph → safe action → human takeover → stale dispatch rejection → fresh-observation resume → Keep to Theorem → open from receipt; owner denial & disconnect failure paths.
- **Slice B — Newly Authored Functional Form:** Load & hot-revise a **Dependency Comparison & Evidence Note** instrument absent from any shipped enum without rebuilding the app. Real user controls drive canonical Theorem owner operations with capability gates and receipts. Persist exact source + revision + scoped bindings; preserve Luau legacy sources/revisions/replay alongside PsychoScript/JS; verify hot replacement, deterministic replay, malformed/runaway/denied update fallback to last-good revision, epoch-fenced callbacks, overlapping `boombox` + brief `camera`/capture priority return without faking hardware capture/audio success.
- **Slice C — Continuity:** Move the same live Ladybird page between pane and detached presentation (preserving JS/form/selection state), enforce single input lease, mount a read-only mirror with multi-reader lease release; open the same Theorem object in Theo and GPUI, edit and read back through canonical owner, explicitly checkpoint/adopt unsaved drafts; collapse/reopen/restart without duplicating agent/run/doc; explicit spawn creates new `AgentId`; survive browser crash and script crash; model binding change preserves `AgentId` and accepted `FigureExpressionRecord`.
- **Slice D — Xanadu & Retained Responsibility:** Point to a source passage/contribution by stable identity + pinned revision + selector + page generation; post attributable concurrent finding alongside user's live typing without globally locking conversation; create a canonical maintained responsibility to keep dependency research current; mutate source while all views are closed and observe genuine owner-fenced update on reopen; demonstrate quiet non-intervening presence.

---

## 6. Integrated Product Witness

1. User researches a software dependency in Platinum; Theo (anchored, subdued) opens a real Ladybird page on the dependency's changelog/spec fixture, indicates a relevant passage with a Xanadu pointer, and yields immediately when the user interacts.
2. User clicks `Keep` on the selected passage; Theorem ingests it and returns an independently readable canonical resource + receipt.
3. Without rebuilding Platinum, a newly authored functional form (**Dependency Comparison & Evidence Note**) is loaded onto Theo bound to that captured resource; the user adjusts a comparison parameter and edits the evidence note through real controls backed by Theorem owner receipts.
4. User opens the same Theorem object in GPUI Platinum, sees the canonical edit, moves the live Ladybird page from pane to detached presentation without losing form/JS state, collapses and reopens views while retaining drafts and ongoing activities.
5. While views are closed, the watched dependency source changes; on reopen, the maintained responsibility surfaces a genuine owner-fenced update with provenance and method receipt.
