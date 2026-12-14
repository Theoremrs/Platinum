# S0 reconciliation and first slices — Platinum Unified Workspace 1.0 (rev 2)

Dated 2026-12-14. Branch `claude/platinum-unified-workspace`, worktree
`.claude/worktrees/unified-workspace`. This records what was reconciled, what was
built, what was executed and what was not. It is not an acceptance decision: no
case in [acceptance-checklist.json](acceptance-checklist.json) is marked passed,
and nothing here was merged, deployed, signed or run against real user or forge
data.

## Pins

| Input | Pin |
| --- | --- |
| Platinum `origin/main` | `1c488f5c` |
| Combined branch head | `b9b43f20` |
| PR #30 / #31 / #32 heads | `e00a3558` / `9c32bd6c` / `72d0758f` |
| Ladybird presence lane | `7768179d` (five commits after the combined head) |
| Theorem-UI (shared terminal crates) | `fe6ffd5c09c59702d3f23caa3229602548e8e11d`, git dependency |
| Theorem (product server, `theorem-ide-host`) | `2397ef6b` |
| T3 Code reference | `f6c4ee5e` |
| Ladybird engine | 2026.49.1 |
| GPUI family | gpui-kit 0.12.0, gpui-pre 0.3.15 (vendored), Rust 1.100.0 |
| Integration head (1.1) | `862e8ccb` |
| Terminal slices (1.2) | `e8326a2d`, `d7b396fd`, `34a16963`, `6ca578c4`, `d42e36ea` (checked at `d42e36ea`) |

## S1 — Platinum 1.1 integration

PR #32 (graph workbench), the five Ladybird presence commits after the combined
head, and PR #31's two ledger records were merged onto the combined head
(`aece182a`, `36a81f1c`, `6c5bdc29`). The owner-contract test was extended to
cover the modelled `message` command with a positive control (`9a4e4787`). The
merge introduced no test weakening; the source worktrees were not touched.

Results at the integration head:

- `cargo test --workspace --locked --no-fail-fast` (browser-free default): 314
  passed, 1 failed; the failure was the owner-contract gap fixed in `9a4e4787`
  (rerun 41/41).
- `cargo clippy --workspace --all-targets -D warnings`: clean.
- `cargo tree` on the default host build: no Ladybird or `gpui-fast` crates.
- `--features ladybird-presence --test ui`: 74 passed, **1 failed (DL-AT-15)**.
- `--test gpu`: 19 passed and 2 blocked by default; 21/21 with the feature.

**Open regression, DL-AT-15.** It fails with `ProcessCrashed("Ladybird
supervisor not running")`. `open_live_ladybird_page` now goes through the
zero-copy Hub (`526a74f8`), but `eval_live_page_js` still requires the old
supervisor. This is a real defect in the merged lane. It is recorded here and
not weakened; it needs the Ladybird lane's owner to move script evaluation
onto the Hub.

## S2 — terminal convergence (D10, §7.4, PUW-043..048)

### What was built

- **Native owner of the shared terminal's effects.**
  [`platinum_theorem::environment_terminal`](../../../apps/platinum-desktop/crates/platinum-theorem/src/environment_terminal.rs)
  is a Rust port of the web client's adapter/session/host behaviour. It
  performs `theorem-workbench-core` terminal effects against the Theorem
  environment host:
  - list, open, attach, control, input, resize, detach and end;
  - live SSE with Last-Event-ID resume;
  - ordered, once-only output with gap catch-up;
  - an idempotent input ledger;
  - truthful refusals.
- **The Shell pane rendered natively.** The Theorem-UI pane
  (`theorem-workbench-process` over `theorem-workbench-vt`) is drawn as GPUI text
  runs in [`shared_terminal`](../../../apps/platinum-desktop/crates/platinum-desktop/src/shared_terminal/mod.rs).
  - Colours are theme tokens.
  - Keys go through the same reported/positional routing as the web root.
  - Pointer, scroll, paste and clipboard effects are handled.
  - Platinum keeps no terminal state machine of its own.
- **Host binding through the existing connection (PUW-045).**
  - `TheoremChatClient::environment_terminal_endpoint` builds the endpoint
    from the environment's admitted session: bearer, expected identity and
    CSRF.
  - The Theorem server forwards `/api/environment/v1/workspaces/*` to the
    tenant's bound IDE host.
  - The loopback `LocalTheoremServer` now implements that forward with the
    product server's admission rules:
    - CSRF and an Idempotency-Key are required on mutations;
    - supervisor routes and `terminal.settle_run` are refused;
    - with no host bound it answers 503 `environment_unavailable`.
- **Workbench mount.**
  - `PLATINUM_SHARED_TERMINAL=environment` binds the pane to the active
    environment and project, and rebinds when either changes.
  - The `PLATINUM_ENVIRONMENT_HOST_*` variables bind a host directly.
  - Otherwise the legacy terminal stays.
  - Toggle Terminal shows or hides the shared pane and moves focus into it and
    back. No local PTY is started behind it.

### What was executed

The host binary is a real `theorem-ide-host --http`, built from Theorem
`2397ef6b`, with a real PTY. Each live test is `#[ignore]` without
`PLATINUM_IDE_HOST_BIN`; an ignored run is not a pass.

| Proof | Command | Result |
| --- | --- | --- |
| Adapter unit tests | `cargo test --locked -p platinum-theorem --lib environment_terminal` | 7/7 |
| Pane unit tests (root, keys, cells, source) | `cargo test --locked -p platinum-desktop --lib shared_terminal` | 14/14 |
| Direct host, real PTY | `PLATINUM_IDE_HOST_BIN=… cargo test --locked -p platinum-theorem --test environment_terminal_live -- --ignored` | 2/2 |
| GPUI window, real host | `PLATINUM_IDE_HOST_BIN=… cargo test --locked -p platinum-desktop --test shared_terminal_ui -- --ignored` | 2/2 |
| Default mounted UI suite | `cargo test --locked -p platinum-desktop --test ui` | 74 passed, 4 ignored |
| Lints | `cargo clippy --locked -p platinum-desktop -p platinum-theorem --all-targets -- -D warnings` | clean |
| Whole browser-free workspace | `cargo test --workspace --locked --no-fail-fast` | 336 passed, 0 failed, 12 ignored (35 binaries); its build overlapped the last edits, so `-p platinum-desktop` was rerun on `d42e36ea`: all pass |

What the live tests establish:

- **Direct host.**
  - The host offers a native shell, and Herdr is listed unavailable with its
    reason.
  - Typed input runs in the PTY, and its output arrives once, in order.
  - A repeated input id is not resent; a reused id with different bytes is
    refused `idempotency_key_reused`.
  - Resize is accepted.
  - After detach, input is refused `terminal_session_not_found`.
  - A second view attaches to the same program and writes to it.
  - A Herdr launch is refused `terminal_protocol_unsupported`, and no shell
    stands in.
  - End returns the program's exit.
- **Through the Theorem connection.**
  - A shell's output returns through the forward.
  - Without CSRF, the open fails `csrf_token_refused`.
  - With no host bound, nothing is offered and the open fails
    `environment_unavailable`.
- **GPUI window.**
  - The chooser lists the host's shell, and the grid fits the window.
  - Enter starts the shell. Typing through GPUI key events produces the
    command's output.
  - Ctrl+C interrupts a running `sleep 37`: checked with `pgrep`, and the
    prompt returns well before the sleep would have ended.
- **Workbench.**
  - The pane is absent before an environment connects.
  - It binds to `proj-default` on connect and runs a command through the
    forward.
  - Toggle Terminal focuses it and gives focus back, without a legacy PTY.
  - Creating a project rebinds the workbench to a new pane on that project's
    workspace.

Each failure control was run as a mutation, then the source was restored from
a copy and verified with `cmp`:

| Mutation | What failed |
| --- | --- |
| Output forwarding dropped | The adapter live test |
| Ctrl chords swallowed | The GPUI test, at "prompt after an interrupt" |
| Wrong host credential in the forwarder | The product-path test: no list arrived |
| A binding that ignores project changes | The workbench test, at the rebind |
| The old toggle path | The workbench test, at "opening the terminal focuses the shared pane" |

### Decisions and limitations

- **Duplicated code pending extraction.** Theorem-UI exposes the palette
  mapping and key routing only in its wasm crate. Platinum carries a port
  (`cells.rs`, `keys.rs`, `root.rs`) until they move to a shared crate. That
  is a source duplication PUW-AT-043 must close, so this does not yet meet
  "no duplicate input state machine on the production path".
- **Colours.** ANSI colours come from the theme's hues, not the web's derived
  lift. A running program's palette is fixed when it is registered; the
  pane's chrome follows theme changes immediately.
- **Not yet implemented.**
  - IME composition (through `EntityInputHandler`) and dead keys.
  - Parsing the `terminal.updated` program reports.
- **Herdr.** Launching under Herdr is refused, because the core has no
  identity check for it yet.
- **Temporary switches.** The direct-host and opt-in switches are temporary,
  to be removed at the PUW-048 cutover. The legacy terminal remains the
  default until then.
- **Fixture server.** `LocalTheoremServer` is a loopback fixture. The product
  path was run against it, not against the deployed Theorem server or a
  tenant's provisioned host.

## Not run or blocked

Statuses in the checklist stay `not_run`, except PUW-AT-048, which is
`blocked`.

- **Terminal cases.**
  - **PUW-AT-043:** the web build and mount from the same sources, and the
    shared-crate negative control.
  - **PUW-AT-044:** web parity, the vim/tmux key matrix, selection and search,
    and injected gaps measured against an independent oracle.
  - **PUW-AT-045:** Herdr, the web cross-client, restart while the host stays
    alive, host loss, stale epoch and the wrong environment.
  - **PUW-AT-046:** agent claim and human takeover against an independent
    command counter, the read-only mirror, and lost acknowledgements.
  - **PUW-AT-047:** the agent terminal, appearance overrides, and human
    visual verification.
  - **PUW-AT-048 (blocked):** migration and retirement are blocked on
    PUW-AT-045's Herdr and web qualification. The legacy `TerminalRegistry`
    and `terminal_view.rs` are not retired.
- **Milestones 1.3–1.5.** All cases not run.
- **Live, human and release gates.**
  - GPU evidence mode.
  - Bundle, signing and notarization: needs authorized credentials.
  - Migration and rollback with a copied profile.
  - The deployed product-server forward.
  - The T3 comparison.
  - The graph cold-start journeys.
  - Dogfood, accessibility and visual sign-off.

## Approvals needed

- Who owns the fix for DL-AT-15: moving script evaluation onto the Hub.
- Extracting the Theorem-UI palette and key routing into a shared crate (a
  change to Theorem-UI).
- The qualification environment for Herdr and the web cross-client, which
  PUW-048 depends on.
- Signing credentials and a release candidate decision, which are out of
  scope here.
