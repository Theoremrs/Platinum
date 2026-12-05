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

## Explicit Scope & Deferred Boundaries

- **Layer 1 (implemented):** Browser-free native GPUI Kit `0.12.0` workbench on current typed Theorem HTTP+SSE, scoped Settings & live Appearance, persistent OS PTY terminal, multi-repository Git/hunk/review workflows, lossless unknown rich parts & unknown panel preservation, resumable onboarding, and idempotent legacy preference migration.
- **T3 Differential Oracle (`PTD-AT-03`) boundary note:** Drives T3's pinned `apps/server/scripts/dev-replay-agent.ts` (`f6c4ee5e39181f11af4b1154c89312e40b581d75`) directly on Node 26 in isolated workspaces; full upstream T3 Electron/web Effect server comparison requires installing `vp`/`pnpm` dependencies and remains an explicit manual/CI gate alongside live external provider authentication.
- **Layer 2 (deferred):** Unity integration, native file index, and Theo desktop orchestration (reserved via typed `ResourceRef` and `UnknownPanelRecord` / `UnknownRichPart` seams).
- **Layer 3 (deferred):** Embedded Ladybird browser runtime and co-browsing (zero browser engine dependencies in Layer 1).
