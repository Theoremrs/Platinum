# Platinum Desktop Pass 4 — Running Implementation Progress

- **Branch:** `feat/platinum-desktop-1.0`
- **Baseline Commit:** `1c428e1c21771df0a9b5e171fe66aae55f3f12a6`
- **Spec:** `PLATINUM-DESKTOP-PASS-4.md` (Findings `F01`–`F15`, Work Packages `P4-01`–`P4-06`, Acceptance `P4-AT-01`–`P4-AT-26`; `LB-01` deferred to a separate bounded branch per Pass 4 §1 & §8).
- **Environment Note:** this host has Apple Development and Apple Distribution codesigning identities but no Developer ID Application identity (`security find-identity -v -p codesigning`, 2026-12-06); the `P4-AT-24` signed/notarized distribution leg is tested for strict non-zero failure and reported as blocked by the missing identity and notary credentials.

## Work Package Status

- [x] `P4-01` — Owner-confirmed approvals & questions (`F06`, `F07`), honest cloud actions (`F08`), real inline queue editor (`F05`) — verified by 60/60 workspace tests including mounted GPUI tests `P4-AT-01..08`
- [x] `P4-02` — Resolved semantic theme tokens (`F02`), v1→v2 migration, candidate warm-neutral + modest-violet theme (`Platinum Slate` / `Platinum Paper`), preview parity, real density geometry tokens (`F01`) — verified by `P4-AT-09..13` unit & mounted UI tests
- [x] `P4-03` — Flatten & harmonize all views (`F03`, `F04`, `F12`, §3–§4) + real density consumption across sidebar, Home, Thread, Composer, Code Review, Devices Map/List, and Settings — verified by measured GPUI bounds (`P4-AT-09`, `P4-AT-14..17`)
- [x] `P4-04` — Normal launch workspace recovery (`F09`), owner-projected capability catalog (`F10`), async non-blocking network/Git ops with cancellation/stale-result fencing (`F11`), active-run & uncertain-send recovery (`P4-AT-25`, `P4-AT-26`) — verified by 70/70 workspace tests including mounted GPUI tests `P4-AT-18..21`, `P4-AT-25`, `P4-AT-26`. Relaunch is same-process reconstruction; see the boundary below
- [ ] `P4-05` — Truthful acceptance driver & mounted UI / property / negative verification tests (`F13`, `P4-AT-22`, `P4-AT-23`) — verified by 72/72 workspace tests including mounted negative owner-disconnect test, fixed regression sequences (one stale-connect ordering, one twelve-step seeded queue sequence), and a `P4-AT-23` protocol/message-path smoke against the pinned T3 replay agent. Partial: the actual-client differential (two clients consuming one provider scenario, comparing transcript, tool lifecycle, approvals, cancellation and reconnection) is not built
- [x] `P4-06` — Hardened macOS packaging (`F14`, fatal signing errors, explicit `--dev-adhoc` vs `--developer-id [--notarize]`, `otool -L` browser-free audit, packaged `--verify-window` smoke launch; `P4-AT-24` distribution signing/notarization leg honestly blocked by 0 codesigning identities on host), honest in-process terminal lifetime (`F15`), and 12 visually-audited Pass 4 Retina Metal screenshots (`screenshots-pass4/`)

## Deferred / Blocked Boundaries

- **`P4-AT-24` (Distribution signing / notarization / Gatekeeper):** Script enforces strict fatal signing/verification and rejects missing identities (`exit 1`), verified directly. Both modes sign with `scripts/platinum.entitlements` (`com.apple.security.device.audio-input`, which voice dictation needs under Hardened Runtime) and fail unless the signed app carries it; verified on the ad-hoc bundle. Actual Developer ID signing, Apple notarization, stapling, clean-account Gatekeeper assessment and a microphone capture in a hardened build are **blocked** on this machine (no Developer ID Application identity). Ad-hoc `--dev-adhoc` bundle is NOT claimed as passing `P4-AT-24`.
- **Relaunch (`P4-AT-18..20`, `P4-AT-25`, `P4-AT-26`, R3, R6):** each relaunch test closes the first window and proves its controller is released (so it can no longer follow a run or write the profile), lets the owner advance or fail while no client is open, then opens the same profile through the launch decision `main` uses (`LaunchConnection::Saved`). It is still the same process with the same in-memory credential store. Process death, a fresh process reading the macOS Keychain, and a packaged Finder launch are **not exercised**.
- **Responsiveness (`P4-AT-21`):** async connect and thread creation return at once and typing completes inside a 1,200 ms wall-clock allowance while owner calls are delayed. No frame-latency or p95 input-to-paint figure is measured.
- **Contrast (`P4-AT-10..13`):** rest-state text against each surface token meets WCAG 4.5:1 for the built-in themes. Rendered hover, pressed, focused and disabled contrast is not measured.
- **Appearance observer:** Match System re-resolves the theme when the window's appearance changes (`observe_window_appearance` in `WorkbenchView`). The resolution itself is tested; the observer firing is not, because GPUI exposes no public way for a test to change a window's appearance.
- **`LB-01` (`LB-AT-01`–`LB-AT-04`):** Ladybird shared-surface GPU integration is deferred to a separate bounded branch/package per Pass 4 §1 & §8 (`not_run / deferred`).

## Pass 4 Review Corrections (PR #29)

The Pass 4 review (`PLATINUM-PASS-4-REVIEW.md`) asked for a bounded correction pass rather than a redesign. Each item below landed as its own commit with a test seen failing first.

- **R1–R6 (owner workflows):** Platinum speaks the Theorem owner's real chat contract; a decision keeps its owner receipt across a thread refresh; Enter waits behind an unresolved send and keeps the next draft; a theme colour that is not hexadecimal is refused; a sign-in finishes without holding the UI thread; a turn whose record cannot be saved is refused; run updates apply only while they still speak for their thread; runs the owner reports live on connect are followed; a damaged profile file is set aside while the rest loads.
- **Acceptance claims:** `P4-AT-23` is named for what it shows (a protocol and message-path smoke) and fails as blocked without its oracle; every relaunch closes the first client first; the responsiveness and contrast boundaries above say what the tests measure.
- **Functional design gaps:** the attachment summary opens to reach every attachment; hover and pressed colours derive from the Platinum theme through the kit's own theme rules (no stale kit defaults); Light, Dark and Match System keep the chosen theme's design (`Platinum Slate` and `Platinum Paper`, `Tokyo Dusk` and `Paper Warm` are pairs); sidebar thread rows grow with large text at every density; resolved decision Details show the complete question, answer, decision, owner receipt and expiry or cancellation reason.
- **Settings:** the form stops growing at 960px so labels stay beside their values, and theme JSON import/export waits behind Appearance > Advanced.
- **Packaging:** the bundle script finds the binary under `CARGO_TARGET_DIR` and signs with the microphone entitlement (see `P4-AT-24` above).

### Open visual refinements

The review recommends letting real daily work guide these; none is claimed done:

- Thread and compact view: more transcript width in small windows (the sidebar takes about a third of the compact capture).
- Keybindings: fewer repeated secondary labels; Edit/Clear on the active or hovered row, keeping keyboard access.
- Devices map: fit the relevant neighborhood and stop truncating basic resource descriptions.
- Devices list: aligned columns for name, kind, status and route.
- Home: fewer repeated presentations of the active thread as project counts grow.
- Code/editor: check pane allocation with realistic files (the editor wraps Rust lines while the conversation keeps most of the width).
