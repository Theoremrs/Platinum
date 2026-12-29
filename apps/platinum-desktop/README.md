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
- **Layer 2 (deferred):** Unity integration, native file index, and Theo desktop orchestration (reserved via typed `ResourceRef` and `UnknownPanelRecord` / `UnknownRichPart` seams).
- **Layer 3 / `LB-01` (deferred):** Embedded Ladybird shared-surface integration and co-browsing (separate bounded branch/package; zero browser engine dependencies in Layer 1).

## RustyWeb search

Open **Search RustyWeb** in the workbench toolbar or press **⇧⌘F**. Search
uses the selected authenticated Theorem environment. **Saved sources** searches
only retained sources on that host. **Web** searches live providers allowed by
the host. **Both** asks for both. **Device only** displays an unavailable
state because Platinum Desktop has no local RustyWeb index. It sends no search
request. Search leaves models and personal ranking off and keeps recent
queries in the current window for the current connection.

The list keeps the host's order and resource identities. Type and domain
facets, and **More loaded results**, operate on the returned window. **Search
again** and **Search more broadly** explicitly start new search runs. A results
host that advertises progress can return a retained preview before the final
rank. **Inspect** reads the same run under current source access. An ordinary
result link opens the current page in the system browser.

Hosts with compatible operations can reopen original evidence, explain a
source's recorded position, rerank the captured pool, compare with My Web off,
refresh from the original run, or return an Answer evidence view. Canvas
shows a read-only evidence map from the same run. The current Answer operation
does not synthesize a response for a models-off search. Replay depends on the
host's bounded run retention. Teaching, method selection, and arranging
Canvas nodes are unavailable in this client.

The native search tests mount the existing workbench or bind the existing
Theorem HTTP client to a loopback wire fixture. To run the narrow suite on the
Theorem host, use:

```sh
~/.local/bin/theorem-cargo submit test --locked -p platinum-desktop --test ui rw30_
~/.local/bin/theorem-cargo submit test --locked -p platinum-theorem rw30_native
```

Those fixtures do not qualify a live RustyWeb engine, provider access, or
screen-reader behavior.
