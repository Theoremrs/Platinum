# Platinum Desktop 1.0 (Browser-Free Native Workbench)

`apps/platinum-desktop/` is the standalone, browser-free native macOS desktop workbench for **Platinum** on **Theorem**, implementing **Layer 1 (`N0`–`N4`)** of `SPEC-PLATINUM-DESKTOP-1.0` using **GPUI Kit `0.12.0`** (`gpui-pre 0.3.15` family).

It is intentionally isolated from the legacy root `frame` Cargo package (Servo + GStreamer) via `exclude = ["deps", "apps/platinum-desktop"]` in the root `Cargo.toml`. Legacy `frame` code, `FRAME_*` environment variables, and browser user profiles are left untouched.

## Workspace Layout

- `crates/platinum-core`: Browser-free domain state, typed IDs & immutable `IntentScope`, scoped `SettingsStore` (`Device` / `Environment` / `Project`) with captured-target failure retry, `AppearanceStore` with live theme switching and lossless unsupported CSS/JSON preservation, `DraftStore` with IME Enter guard and captured voice routing, `PanelLayoutStore` preserving unknown panels, idempotent `OnboardingStore`, generation-fenced `StreamProjector` + `ThreadCatalog`, idempotent legacy preference migration, and Layer 1 T3 parity inventory.
- `crates/platinum-theorem`: Current typed Theorem transport (`theorem-chat/1` HTTP + SSE `/api/chat/v1/*`, `/v1/theorem/agent/stream/*`, `/api/resources/v1` `theorem.resource-ref/1`), per-environment `ConnectionSupervisor` (zero cross-environment fallback on revocation), real OS PTY `TerminalRegistry` (`portable-pty` + `vt100`), real multi-repository Git/hunk/review `ScmService`, and opt-in `local-server` loopback test harness (`--features local-server`, excluded from default `platinum-desktop` production builds).
- `crates/platinum-desktop`: Native GPUI Kit `0.12.0` desktop workbench (`WorkbenchView`, `DesktopController`, T3-derived `SidebarView`, `ThreadWorkspaceView`, `ComposerView`, `SettingsView`, `TerminalView`, `GitReviewView`) plus headless `#[gpui_kit::test]` UI integration tests (`tests/ui.rs`).
- `crates/platinum-t3-bridge`: Dev-only T3 Code oracle bridge pinned to commit `f6c4ee5e39181f11af4b1154c89312e40b581d75`, driving T3's `apps/server/scripts/dev-replay-agent.ts` over NDJSON JSON-RPC 2.0 (excluded from `platinum-desktop` production dependencies).
- `crates/platinum-acceptance-driver`: Real `platinum-acceptance-driver/1` NDJSON driver for `acceptance/run_acceptance.py` (`PTD-AT-01`..`PTD-AT-15`).

## Toolchain & Commands

`gpui-pre-macros 0.3.15` requires Rust `1.100.0`, pinned in `apps/platinum-desktop/rust-toolchain.toml`. Ensure rustup's `cargo` precedes Homebrew (`export PATH="$HOME/.cargo/bin:$PATH"`):

```bash
cd apps/platinum-desktop

# Formatting & strict workspace lints
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings

# Build browser-free production binary (zero Servo/GStreamer/Ladybird/T3 server/axum)
cargo build --locked -p platinum-desktop
cargo tree --locked -p platinum-desktop --edges normal

# Run all unit, Theorem HTTP+SSE/PTY/SCM, and headless GPUI Kit UI integration tests
cargo test --workspace --locked

# Launch native macOS workbench (optional --verify-window smoke mode)
./target/debug/platinum-desktop --verify-window
# Or connect directly to a running Theorem server & workspace repos:
./target/debug/platinum-desktop \
  --theorem-url http://127.0.0.1:4100 \
  --workspace-root /path/to/repo-a \
  --workspace-root /path/to/repo-b
```

## Running the Diagnostic Acceptance Suite (`PTD-AT-01`..`PTD-AT-15`)

Build both binaries and invoke `acceptance/run_acceptance.py` with the spec and source manifest:

```bash
cargo build --locked -p platinum-desktop -p platinum-acceptance-driver

python3 /path/to/acceptance/run_acceptance.py \
  --driver-json '["/abs/path/apps/platinum-desktop/target/debug/platinum-acceptance-driver","--native-build","/abs/path/apps/platinum-desktop/target/debug/platinum-desktop","--workspace-root","/abs/path/Platinum","--t3-repo","/abs/path/t3code"]' \
  --spec /path/to/SPEC-PLATINUM-DESKTOP-1.0.md \
  --sources /path/to/SOURCE-MANIFEST.json \
  --output /path/to/acceptance-evidence/run-001
```

## Design Lab (`SPEC-THEOREM-DESIGN-LAB-1.0`)

The Design Lab (`crates/platinum-desktop/src/design_lab.rs`) is mounted in the workbench. Open it with `alt-cmd-,`, the command palette's "Open Design Lab", the app menu, or Settings > Appearance.

- **Owner.** Designs are recipes held by `platinum-core`'s `AppearanceStore`: named immutable revisions, an isolated candidate, explicit workbench preview, activation and restore. The Lab edits the candidate; the workbench changes only when a person previews or activates.
- **Design IR.** `vendor/theorem-design-language` is a byte-exact copy of Theorem's `rustyredcore_THG/crates/theorem-design-language` at the commit in `vendor/theorem-design-language.pin`. Change it in Theorem, re-vendor, and check with `scripts/check-design-language-vendor.sh <theorem checkout>`.
- **Modes.**
  - Make, Graph and Understand edit the candidate shown on the component stage.
  - Understand fits a PNG capture locally, off the UI thread, with `platinum-core`'s `design_infer::infer_capture`. That runs the design language's shape inference and its material inference. When one frame fits more than one material, it shows each material as its own proposal rather than claiming one.
  - "Ask Pattern Language" sends the same capture to Theorem's Pattern Language service through `platinum-theorem`'s `pattern_language` client: `import_evidence`, then `infer`. The client uses the native route `POST /api/environment/v1/tools/pattern_language/call` on the connected Theorem environment; MCP is not involved. The Lab shows the service's program, alternatives, unidentifiable variables, the next evidence to collect and its receipt. A proposal is staged only when a person chooses "Use", and nothing is activated. Without a connected environment the Lab says why.
  - GPU (`src/design_lab/gpu_bench.rs`) shows the host-pass specimens: particles, shader skin, the SDF material with a live recipe editor, and glass with named fallbacks.
  - The GPU bench is built the first time its mode opens, and a specimen encodes only while it is shown.
  - The GPU specimens draw in the app's current appearance, so that mode does not show the component stage.
- **GPU host.** `src/gpu/` runs custom passes on GPUI's own Metal device through the vendored `gpui-pre-apple` patch (`vendor/PATCHES.md`).
  - At launch, `main.rs` registers the pass types (`gpu::install`).
  - It then reports `gpu::design_host()` to the appearance owner every 2 s. That is `backdrop` while glass can sample the scene, plus the system's Reduce transparency setting.
  - `DesktopController::set_design_environment` re-resolves only when either changes.
  - The Lab re-resolves its specimens whenever the store's resolve options change.
- **Role materials.** `design_paint::RoleSurface` is the one projection from a resolved role to paint, used by the Lab's composer specimen, the workbench composer and the navigation sidebar.
  - Glass samples the scene through the renderer's backdrop pass with the design's own blur, refraction and edge light, clipped, refracted and edge-lit on the role's exact outline (`backdrop_outline`; the vendored patch is DL-004 in `vendor/PATCHES.md`). A boolean shape has no single outline and draws the frosted fallback with the reason "the shape has no single outline".
  - The tint alpha is the design's tint opacity, raised only as far as keeps text at 4.5:1 over a black or white backdrop.
  - Reduce transparency (the Lab's condition or the system's), a renderer that cannot sample, the user's override and a surface over the renderer's size limit each draw a named fallback that samples nothing.
  - Paper draws its base color only; its grain is not drawn natively, and the status says so.
  - The Material section shows what this window draws for the selected role, in words (`design-lab-material-status`), including any fallback and its reason.
  - The Lab can paint plain, striped or gradient ground behind the composer specimen, still or moving ("Behind the composer"); it holds still while the Lab's reduce motion condition is on.
  - A shadow under a translucent material shows through it, as the ground it is cast on.
- **Theorem UI.** "Export for Theorem UI" writes the projection described in `docs/plans/design-lab/projections.md`.
- **Tests.**
  - `cargo test --locked -p platinum-desktop --test ui design_lab_acceptance`: mounted workbench on GPUI's test platform. It proves routes, element state, controls and painted text, not pixels.
  - `cargo test --locked -p platinum-desktop --test gpu`: real Metal renderer in offscreen windows. It checks pixels, GPU counters and readbacks. `PLATINUM_GPU_EVIDENCE=1` writes `evidence/gpu/acceptance.json` and `evidence/collages/`. `PLATINUM_GPU_CASES=DL-GLASS,GPU-AT-05` runs only the cases whose id starts with a listed prefix, and a filtered run never writes the report.
  - `cargo test --locked -p platinum-core --test design_store`: the owner's migration, staging, failure and bundle contracts.
- **Evidence.**
  - `evidence/LEDGER.md`: sources, licenses and reference hashes.
  - `docs/plans/design-lab/VERIFICATION-LEDGER.md`: one row per acceptance test, with its status and limits.
- **Limits.**
  - An accepted or workbench-previewed design draws two mounted surfaces through `design_paint::RoleSurface`. The composer takes its role's shape, material (glass included), outline and elevation. The navigation sidebar takes its role's material, edge color and elevation; it meets the window frame on three sides, so its shape cannot show and glass there is sampled on a rectangle.
  - The workbench composer sits below the transcript rather than over it, so in the workbench its glass samples the plain thread ground. Blur and refraction over moving content are verified in the Lab (`DL-GLASS-lab`); the workbench case (`DL-GLASS-workbench`) verifies capture, edge light, containment and Cancel. The other roles (workspace ground, toolbar, row, status, input, content, popover, artifact, presence and the terminal and browser hosts) take the design's palette through the kit theme but not their own material, geometry or elevation; the Lab draws those on its specimens.
  - The Lab's own chrome follows the revision's palette through the kit theme; it has no composer-like surface of its own.
  - The kit's `Button::selected` state is not exposed to accessibility, so the Lab's segmented choices announce their label but not their selection.
  - The Pattern Language call has been tested against the route's response shapes, not against a running Theorem server. Activation through that route is refused until the host has an approval verifier.

## Explicit Scope, Operational Contracts & Deferred Boundaries

- **Layer 1 (implemented):** Browser-free native GPUI Kit `0.12.0` workbench on current typed Theorem HTTP+SSE, owner-confirmed approvals & questions, resolved semantic theme v2 with density layout geometry, normal launch workspace recovery (`connections.json` non-secret descriptors + OS Keychain tokens), owner-projected model/account capabilities, async non-blocking network/Git operations, active-run cursor resume, uncertain-send idempotent retry, scoped Settings, multi-repository Git/hunk/review workflows, lossless unknown rich parts & unknown panel preservation, resumable onboarding, and idempotent legacy preference migration.
- **Terminal Lifetime (`F15`):** Integrated terminal sessions are **in-process host OS PTYs** managed by Platinum's `TerminalRegistry`. Closing or detaching the terminal pane and switching themes keep running processes alive while Platinum stays open; exiting Platinum ends in-process PTYs (sessions do not survive full app restart unless backed by a remote/durable runner such as Herdr).
- **macOS Packaging & Distribution Policy (`F14`, `P4-AT-24`):**
  - `./scripts/bundle-macos.sh` requires an explicit signing mode and treats all `codesign` / verification failures as fatal (no `|| true`):
    - `--dev-adhoc [--profile debug|release]`: local development bundle only (ad-hoc signed, verified with `codesign --verify --deep --strict`; explicitly NOT a signed/notarized distribution artifact).
    - `--developer-id "<Developer ID Application: ...>" [--notarize --notary-profile <profile>]`: signed with Hardened Runtime (`--options runtime --timestamp`), strictly verified, and optionally notarized (`notarytool`), stapled (`stapler`), and Gatekeeper-assessed (`spctl --assess --type execute`).
    - Both modes sign with `scripts/platinum.entitlements` (`com.apple.security.device.audio-input`, required for voice dictation under Hardened Runtime) and fail unless the signed app carries it. The script reads the binary from `CARGO_TARGET_DIR` when it is set.
  - **Update & recovery policy:** Platinum Desktop stores durable non-secret workspace state (`connections.json`, `settings.json`, `appearance.json`, `keybindings.json`, `panels.json`, `drafts.json`, `review_drafts.json`) inside the user profile directory (`~/Library/Application Support/platinum-desktop` by default) and secret tokens in macOS Keychain (`platinum-desktop-theorem`, overridable via `PLATINUM_KEYCHAIN_SERVICE` for isolated tests). Manual direct-download upgrades replace `Platinum.app` in-place without resetting the profile directory; unreadable or corrupt preference files fall back safely without discarding unrelated user drafts or unknown panel/part records.
- **Verification Tiers (`F13`):**
  - `cargo test --locked -p platinum-desktop --test ui` exercises the **mounted native GPUI `WorkbenchView`** with real `LocalTheoremServer`, real OS PTYs, and real Git repos.
  - `platinum-acceptance-driver` (`PTD-AT-01`..`PTD-AT-15`) runs real owners alongside contract-level `FixtureState` observations explicitly tagged `evidence_tier: "contract_fixture"` (never claiming mounted GPUI window UI except where `--verify-window` launches the native binary).
- **T3 oracle (`PTD-AT-03`, `P4-AT-23`) boundary note:** `pass4_at_23_smoke_t3_replay_text_reaches_platinum_transcript` is a protocol and message-path smoke test. It runs T3's pinned `apps/server/scripts/dev-replay-agent.ts` (`f6c4ee5e39181f11af4b1154c89312e40b581d75`) on Node, installs that assistant text as the reply of Platinum's local owner, sends the same prompt through the mounted composer, and checks that the transcript paints the same prose in order. It does not compare two independently running clients: T3's tool calls, permission request, plan updates, cancellation and reconnection are not compared, so actual-client parity remains incomplete. The test is ignored by default; run it with `PLATINUM_T3_ORACLE_REPO=<T3 checkout at the pin> cargo test -p platinum-desktop --test ui pass4_at_23 -- --ignored`. A missing variable or a checkout at another commit fails as blocked rather than passing. The full upstream T3 Electron/web Effect server needs `vp`/`pnpm` dependencies and remains outside this host.
- **Layer 2 (deferred):** Unity integration and native file index remain deferred (reserved via typed `ResourceRef` and `UnknownPanelRecord` / `UnknownRichPart` seams).
- **Opt-in Ladybird + Programmable Theo (`--features ladybird-presence`, Pass 5):** Isolated in `crates/platinum-ladybird` (real multi-process Ladybird `2026.49.1` supervisor + macOS `IOSurface`/`CVPixelBuffer`/Apple Metal GPU bridge) and `crates/platinum-theo` (sandboxed PsychoScript/JS functional forms runtime, PR #28 `.luau` lossless catalog preservation, overlapping `boombox`/`camera` activity arbitration, and anchored Rune bridge seam). Strictly excluded from default `platinum-desktop` builds so Layer 1 stays 100% browser-free (`cargo tree --locked -p platinum-desktop --edges normal` + `./scripts/bundle-macos.sh` remain green). See [`docs/plans/platinum-theo-ladybird/`](../../docs/plans/platinum-theo-ladybird/SPEC-PLATINUM-THEO-LADYBIRD-1.0.md) for the specification, acceptance matrix (`PTL-AT-01`–`PTL-AT-20`), and verification ledger.
