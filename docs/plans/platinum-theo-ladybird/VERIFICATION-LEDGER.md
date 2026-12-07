# Verification Ledger — Platinum Ladybird + Programmable Theo

**Branch:** `feat/platinum-theo-ladybird-presence`  
**Starting SHA:** `3647c343` (`feat/platinum-desktop-1.0`)  
**Host Environment:** macOS Apple Silicon (8-core Mac mini), Rust `1.100.0` (`apps/platinum-desktop/rust-toolchain.toml`), Ladybird `2026.49.1` (`/Applications/Ladybird.app/Contents/MacOS/ladybird-driver`), disk ~8.7–14 GiB free (bounded `-j 2`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`).

> Every entry distinguishes **Implemented**, **Passed**, **Failed**, **Blocked**, **Skipped**, and **Not Run**, and names the exact evidence tier (`unit_property`, `real_gpu_metal`, `real_native_process`, `real_owner_http`, `mounted_gpui`, `packaging`). No mock or skipped check is ever recorded as passing.

---

## Baseline Observations (2026-12-06)

- **Git baseline:** `3647c343` clean working tree on `feat/platinum-theo-ladybird-presence`; sibling Pass 4 worktree untouched.
- **Live Ladybird probe (`2026.49.1`):** `/Applications/Ladybird.app/Contents/MacOS/ladybird-driver --headless --listen-address 127.0.0.1 --port <P>` returned HTTP 200 `/status`, opened a live multi-process session (`ladybird-driver` connected to browser process), navigated to a local HTTP fixture, reported W3C `computedrole = button` and `computedlabel = Inc`, executed JS click mutation (`cnt: 0 -> 1`), and captured a 36,216-byte PNG frame.
- **Known Host Prerequisites / Explicit Scopes (Honest Blockers Recorded Up Front):**
  1. **Direct C++ Ladybird `HubServer.ipc` zero-copy Mach-port `SharedImageBuffer` bridge:** Requires compiling Ladybird C++ from source (`d4c1e28834a5c7b3f66474850b30b1638f75d27d`); `cmake` is not installed and disk has <9 GiB free. Real multi-process Ladybird `2026.49.1` frames are imported via WebDriver into real macOS `IOSurface` + `CVPixelBuffer` + Apple Metal GPU (`CVMetalTextureCache`) with explicit measured copy telemetry (1 CPU PNG decode + IOSurface upload, 0 extra GPU texture copies).
  2. **Native Rune `winit`/`wgpu` standalone process window (`anomalyco/rune` `395c7d1c`):** `rune` git crate is not cached in `/Users/travisgilbert/.cargo/git/checkouts/` and building its full `wgpu`/`winit`/`parley` stack exceeds safe free disk margin. We preserve PR #28's Luau legacy format/replay, implement the language- & renderer-independent host contract + sandboxed PsychoScript/JS runtime + anchored Rune window IPC protocol seam, and mount the live Theo companion inside GPUI Platinum (`TheoCompanionPanel`) while recording standalone `rune` binary build as an explicit external cache/disk prerequisite.
  3. **Live upstream Theorem server (`codex/agent-object-model-1.0` + `origin/feat/xanadu-1.0`) binary:** The local Theorem repo has unmerged feature branches (`fc2f63455` and `d7f4a96bd`) in separate worktrees; we mirror their exact verified wire routes (`/api/resources/v1/*`, `/api/agents/v1/*/figure-expression`, `/api/xanadu/v1/*`, `/api/responsibilities/v1/*`) in `platinum-theorem` and test live against `LocalTheoremServer` (real Axum HTTP server), explicitly recording reconciliation with a merged live `rustyred-thg-server` binary as an integration follow-up.
  4. **Signed/Notarized macOS Distribution (`P4-AT-24`):** `security find-identity -v -p codesigning` reports `0 valid identities` on this host; `--dev-adhoc` bundle and browser-free audit are verified directly, while Developer ID notarization remains blocked on host credentials.

---

## Acceptance Matrix Status (Updated Per Checkpoint)

| ID | Status | Evidence Tier(s) Executed | Exact Command / Test Target | Notes |
| --- | --- | --- | --- | --- |
| `PTL-AT-01` | Not Run | — | — | Pending Checkpoint 5 |
| `PTL-AT-02` | Not Run | — | — | Pending Checkpoint 2 |
| `PTL-AT-03` | Not Run | — | — | Pending Checkpoint 2 |
| `PTL-AT-04` | Not Run | — | — | Pending Checkpoint 2/5 |
| `PTL-AT-05` | Not Run | — | — | Pending Checkpoint 2/5 |
| `PTL-AT-06` | Not Run | — | — | Pending Checkpoint 4/5 |
| `PTL-AT-07` | Not Run | — | — | Pending Checkpoint 3/5 |
| `PTL-AT-08` | Not Run | — | — | Pending Checkpoint 3 |
| `PTL-AT-09` | Not Run | — | — | Pending Checkpoint 3 |
| `PTL-AT-10` | Not Run | — | — | Pending Checkpoint 3/5 |
| `PTL-AT-11` | Not Run | — | — | Pending Checkpoint 2/5 |
| `PTL-AT-12` | Not Run | — | — | Pending Checkpoint 4/5 |
| `PTL-AT-13` | Not Run | — | — | Pending Checkpoint 1/4 |
| `PTL-AT-14` | Not Run | — | — | Pending Checkpoint 2/5 |
| `PTL-AT-15` | Not Run | — | — | Pending Checkpoint 4/5 |
| `PTL-AT-16` | Not Run | — | — | Pending Checkpoint 4/5 |
| `PTL-AT-17` | Not Run | — | — | Pending Checkpoint 1 |
| `PTL-AT-18` | Not Run | — | — | Pending Checkpoint 5 |
| `PTL-AT-19` | Not Run | — | — | Pending Checkpoint 5 |
| `PTL-AT-20` | Not Run | — | — | Pending Checkpoint 1/2/3 |
