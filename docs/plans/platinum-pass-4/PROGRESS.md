# Platinum Desktop Pass 4 — Running Implementation Progress

- **Branch:** `feat/platinum-desktop-1.0`
- **Baseline Commit:** `1c428e1c21771df0a9b5e171fe66aae55f3f12a6`
- **Spec:** `PLATINUM-DESKTOP-PASS-4.md` (Findings `F01`–`F15`, Work Packages `P4-01`–`P4-06`, Acceptance `P4-AT-01`–`P4-AT-26`; `LB-01` deferred to a separate bounded branch per Pass 4 §1 & §8).
- **Environment Note:** `security find-identity -v -p codesigning` reports `0 valid identities found` on this host; `P4-AT-24` signed/notarized distribution leg will be tested for strict non-zero failure and honestly reported as blocked by missing signing identity/credentials.

## Work Package Status

- [x] `P4-01` — Owner-confirmed approvals & questions (`F06`, `F07`), honest cloud actions (`F08`), real inline queue editor (`F05`) — verified by 60/60 workspace tests including mounted GPUI tests `P4-AT-01..08`
- [x] `P4-02` — Resolved semantic theme tokens (`F02`), v1→v2 migration, candidate warm-neutral + modest-violet theme (`Platinum Slate` / `Platinum Paper`), preview parity, real density geometry tokens (`F01`) — verified by `P4-AT-09..13` unit & mounted UI tests
- [x] `P4-03` — Flatten & harmonize all views (`F03`, `F04`, `F12`, §3–§4) + real density consumption across sidebar, Home, Thread, Composer, Code Review, Devices Map/List, and Settings — verified by measured GPUI bounds (`P4-AT-09`, `P4-AT-14..17`)
- [x] `P4-04` — Normal launch workspace recovery (`F09`), owner-projected capability catalog (`F10`), async non-blocking network/Git ops with cancellation/stale-result fencing (`F11`), active-run & uncertain-send recovery (`P4-AT-25`, `P4-AT-26`) — verified by 70/70 workspace tests including mounted GPUI tests `P4-AT-18..21`, `P4-AT-25`, `P4-AT-26`. Relaunch is same-process reconstruction; see the boundary below
- [ ] `P4-05` — Truthful acceptance driver & mounted UI / property / negative verification tests (`F13`, `P4-AT-22`, `P4-AT-23`) — verified by 72/72 workspace tests including mounted negative owner-disconnect test, fixed regression sequences (one stale-connect ordering, one twelve-step seeded queue sequence), and a `P4-AT-23` protocol/message-path smoke against the pinned T3 replay agent. Partial: the actual-client differential (two clients consuming one provider scenario, comparing transcript, tool lifecycle, approvals, cancellation and reconnection) is not built
- [x] `P4-06` — Hardened macOS packaging (`F14`, fatal signing errors, explicit `--dev-adhoc` vs `--developer-id [--notarize]`, `otool -L` browser-free audit, packaged `--verify-window` smoke launch; `P4-AT-24` distribution signing/notarization leg honestly blocked by 0 codesigning identities on host), honest in-process terminal lifetime (`F15`), and 12 visually-audited Pass 4 Retina Metal screenshots (`screenshots-pass4/`)

## Deferred / Blocked Boundaries

- **`P4-AT-24` (Distribution signing / notarization / Gatekeeper):** Script enforces strict fatal signing/verification and rejects missing identities (`exit 1`), verified directly; actual Developer ID signing, Apple notarization, stapling, and clean-account Gatekeeper assessment are **blocked** on this machine (`security find-identity -v -p codesigning` reports `0 valid identities found`). Ad-hoc `--dev-adhoc` bundle is NOT claimed as passing `P4-AT-24`.
- **Relaunch (`P4-AT-18..20`, `P4-AT-25`, `P4-AT-26`, R3, R6):** each relaunch test closes the first window and proves its controller is released (so it can no longer follow a run or write the profile), lets the owner advance or fail while no client is open, then opens the same profile through the launch decision `main` uses (`LaunchConnection::Saved`). It is still the same process with the same in-memory credential store. Process death, a fresh process reading the macOS Keychain, and a packaged Finder launch are **not exercised**.
- **Responsiveness (`P4-AT-21`):** async connect and thread creation return at once and typing completes inside a 1,200 ms wall-clock allowance while owner calls are delayed. No frame-latency or p95 input-to-paint figure is measured.
- **Contrast (`P4-AT-10..13`):** rest-state text against each surface token meets WCAG 4.5:1 for the built-in themes. Rendered hover, pressed, focused and disabled contrast is not measured.
- **`LB-01` (`LB-AT-01`–`LB-AT-04`):** Ladybird shared-surface GPU integration is deferred to a separate bounded branch/package per Pass 4 §1 & §8 (`not_run / deferred`).
