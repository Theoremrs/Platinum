# Platinum Graph Workbench — S0 Reconciliation & Mental Model Architecture

**Date:** 2026-12-10  
**Worktree Branch:** `gemini/platinum-mental-modeling-e2e-20261210`  
**Base Commit:** `1c488f5c8de5a53a76ff4e09b5d67fcf4993be94` (`origin/main`)  
**Product Surface:** Platinum GPUI Desktop (`apps/platinum-desktop/`, GPUI Kit `0.12.0` / `gpui-pre 0.3.15` on Rust `1.100.0`)

## 1. S0 Repository, Branch & Workflow Reconciliation

### Branch & Owner Audit
- `origin/main` (`1c488f5c8d`) has an identical working tree to `origin/feat/platinum-desktop-1.0` (`e00a35587c`, PR #30; PR #29 squash-merged into `main`).
- `origin/feat/design-lab-1.0` (`9c32bd6c`, PR #31) implements Design Lab 1.0 (`SPEC-THEOREM-DESIGN-LAB-1.0`) with vendored Metal patches and is a separate draft lane; it does not implement `GWB-1.0`.
- `origin/claude/pm-canvas` (`86601a73`) belongs to the legacy `frame` Servo browser spatial canvas, predating `apps/platinum-desktop/`.
- No branch in `Platinum`, `Theorem`, or `Theorem-UI` currently implements `SPEC-GPUI-GRAPH-WORKBENCH-1.0`. Stacking cleanly on `origin/main` in this isolated worktree avoids duplicating or clobbering any active lane.

### Installed Workflow Status
- **`/Ub` mode (`ub-mode`):** **Activated.** Located at `/home/sprite/.agents/skills/ub-mode/SKILL.md` (SHA-256 `4120873db2e3681ea9b7de4d7105fc9d3406657c9ada91ce77b9b3c4962f3202`). All three phases (*First Make it Work*, *Then Make it Right*, *Practice*) govern this delivery, including TDD, pure domain modeling, boundary validation, small ordered commits, and action logging.
  - **Unavailable companion CLIs:** Optional external CLI tools named in `ub-mode` (`crapper`, `dryer`, `mutator`) are not installed on this Sprite (`which` returned not found). Complexity hygiene, deduplication, and explicit mutation-control checks are executed manually and documented honestly.
- **`mental-modeling` skill:** **Not installed** on this Sprite (verified across `~/.agents/skills`, `~/.claude/skills`, `~/.codex/skills`, `~/.gemini/skills`, and `theorem-workstation-manifest.json`). Per the handoff, its complete 5-step workflow is reproduced in `sources/MENTAL-MODELING-AGENT-HANDOFF.md` and followed directly.

### Missing Upstream `GWB-1.0` Package Disclosure
The original GPUI Graph Workbench 1.0 archive (`SPEC-GPUI-GRAPH-WORKBENCH-1.0.md`, `ACCEPTANCE-GPUI-GRAPH-WORKBENCH-1.0.md`, `acceptance/cases.json`, `VALIDATION-REPORT.md`) is **not present** in this repository or accessible local handoff directories on this Sprite.
- All known inherited obligations cited in `PLATINUM-MENTAL-MODEL-AMENDMENT-1.0.md` are preserved without renumbering or softening: **126 original requirement IDs**, **34 executable cases**, **45 supplemental scenarios**, **18 residual gates**, and separate evidence authorities (including `GWB-FND-*`, `GWB-PGM-*`, `GWB-CTL-*`, `GWB-DOM-*`, `GWB-DES-*`, `GWB-MAP-*`, `GWB-ART-*`, `GWB-EDT-*`, `GWB-EXT-*`, `GWB-PKG-*`, `GWB-PER-*`, `GWB-DEM-001..005`, `GWB-GATE-002/006/011`, `GWB-AT-DES-014`).
- **Full `GWB-1.0` conformance is NOT claimed** while the original 126-requirement / 34-case specification archive remains absent locally.
- The four user-supplied amendment/handoff files are preserved as extracted text (with original upload SHA-256 digests and non-byte-exact disclaimers) in [`sources/`](sources/PROVENANCE.md).

## 2. Mental Model Card & Data-Oriented Architecture (`DOD-001`..`DOD-008`)

### Standalone Library Boundary (`crates/gpui-graph-workbench`)
Per the handoff and `GWB-MM-T08` (`EXT-010`, `PKG-003`, `DEM-005`), the Graph Workbench core library is a standalone crate in `apps/platinum-desktop/crates/gpui-graph-workbench/` with **zero dependency on `platinum-theorem`, `platinum-core`, or `gpui-kit`**.
- External consumers register custom operation kinds, custom value types, executors, and truthful unsupported states purely through public traits (`OperationRegistry`, `OperationExecutor`, `ObjectOwner`, `CanvasStore`, `ExecutionOwner`) without modifying core.

### Ownership, Identity & Lifetime Matrix (`DOD-001`..`DOD-007`)

| Data Entity | Stable Identity | Authoritative Owner | Storage / Persistence | Lifetime & Invariants |
| --- | --- | --- | --- | --- |
| Saved Canvas & Placements | `CanvasId`, `PlacementId`, optional `SpaceId` | `FileCanvasStore` (`<profile_dir>/workbench/canvases.json`) | Atomic JSON, bounded capacity (`MAX_CANVASES`, `MAX_PLACEMENTS_PER_CANVAS`) | Created empty with zero program/model/trigger/run requirement. Layout positions (`CanvasPoint`) live on placements only; moving never changes object/program identity or machine bindings. Removing a placement never deletes the underlying object/result. Closing a view never cancels or stops runs. |
| Typed Material Objects (Inputs) | `ObjectId`, monotonic `Revision` | `FileObjectStore` (`<profile_dir>/workbench/objects.json`) | Atomic JSON, content SHA-256 digest | Exists independently of any canvas or execution. Editing `80 -> 100` bumps `Revision` immediately, preserves connections, never auto-executes, and never overwrites prior saved `ResultRecord`s. |
| Registered Operations (Steps) | `OperationKindId`, `StepId` | `OperationRegistry` (host + consumer extensions) | In-memory typed registry with search aliases (`total`, `sum`, `subtract`, `remaining`, `budget`, etc.) | Declares accepted input ports, produced output ports, `RelationshipKind`, `ExecutionPolicy` (`DeterministicLocal`, `ManualOnly`, `ExternalProvider`, `Unsupported`), and human-readable target/action text. Manual tasks never fabricate executions. |
| Typed Connections | `ConnectionId` | `CanvasRecord.connections` validated by `validate_connection` | Atomic JSON inside canvas record | Explicitly carries `RelationshipKind`: `UsesResult`, `MustFinishBefore`, `AssignedTo`, `Contains`. Adjacency/position creates zero connections. Type/unit/cycle validation rejects incompatible attempts locally with a remedy while keeping all cards and edits intact. |
| Saved Results & Execution Ledger | `ResultId`, `RunId` | `FileExecutionStore` (`<profile_dir>/workbench/executions.json`) | Atomic JSON with durable `dispatch_count` and per-run records (`Pending -> Running -> Completed / Failed / Cancelled`) | Every `ResultRecord` captures immutable `input_basis` (source ID, revision, digest, summary). `evaluate_freshness` compares basis vs live upstream revisions (`Current` vs `Stale`). Reopening or placing a result on another canvas is read-only (`dispatch_count` never increases). |
| Active Agent Runs & Steering | `ScopedThreadKey`, `RunId`, `IdempotencyKey`, `message_id` | Theorem owner (`POST /v1/theorem/agent/stream/{run_id}/commands`, `command: "message"`) + `LocalTheoremServer` + `StreamProjector` | Owner event log (`CHAT.MESSAGE.INBOUND`, `CHAT.MESSAGE.DELIVERED`, `CHAT.MESSAGE.PART`, `RUN.CLOSED`) + durable `DraftStore` | Matches Theorem's real `theorem_agent_stream.rs` contract verbatim. Strictly separates `PendingDelivery`, `AcceptedQueued` (`CHAT.MESSAGE.INBOUND`), `Applied` (`CHAT.MESSAGE.DELIVERED`), `ResultProduced`, `Rejected`, and `UndeliveredOnEnd`. Retained draft + target recipient survive compact/full toggle, context switches, and selection changes. |

### Action Contract Summary (Task A & Task B)
- **Open workbench (`⇧⌘G` / Home / Sidebar / Command Palette):** View-only navigation; dispatches zero runs.
- **New canvas:** Creates an empty saved canvas (`space_id: None` by default, optional Space assignment deferred) with immediate `Add input` and `Add step` cues.
- **Add input:** Creates typed `NumericList` (exact minor-unit currency arithmetic, zero float drift) or `CurrencyScalar` (e.g. budget `300`) or `TextNote` (for incompatible-connection recovery testing) persisted immediately in `ObjectOwner`.
- **Add step:** Task-language search (`total` / `sum`, `subtract` / `budget` / `remaining`, manual task, dependency-gated step) showing expected inputs, output, and execution target before adding.
- **Connect (pointer & keyboard):** Named ports with pointer click-to-connect + keyboard connection controls; local refusal explanation + remedy on type/unit mismatch, zero data loss.
- **Run calculation:** Explicit contextual button beside named inputs and target (`Local deterministic calculation`); visibly distinguishes `Pending` from `Completed`, records independent owner `ResultRecord` and `dispatch_count`.
- **Revise input:** Direct inline edit (`80 -> 100`) updates `ObjectOwner` revision, retains connections, visibly flags prior `250` result as `Based on earlier inputs (stale)` until explicit rerun produces `270`.
- **Reuse result:** `"Use result"` action creates a typed reference connection from the canonical `ResultId` (`270`) into a new `Subtract` calculation (`300 - 270 = 30`) without retyping or rerunning unrelated steps.
- **Close / Reopen canvas:** `"Close canvas"` returns to workbench home / ordinary navigation without stopping runs; reopening restores all objects, steps, connections, and results with `dispatch_count` unchanged.
- **Steer active run (Task B):** Compact Active Work Overview -> supported compact control -> Expand -> Bottom composer names recipient (`<thread> · <run_id>`) and timing (`Apply to this run at its next checkpoint`), preserving unsent draft and target across collapse/reopen, History inspection, and owner rejection/recovery.
- **Machine defaults (`GWB-MM-T04`):** Moving a computer card updates layout only; `"Use this computer for future runs"` changes future admission default while existing runs retain their bound machine.

### Optional Image Witness Scope
Per `PLATINUM-MENTAL-MODEL-AMENDMENT-1.0.md` §3, the optional image journey is a separate scope proposal, not an inherited requirement for core-library consumers. It is **not** silently bundled or substituted with deterministic resize/grayscale claims in this slice.
