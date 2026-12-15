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
| Theorem-UI (shared terminal crates) | `bc08f422e27445318b13b26d1cb21729d4e1977b`, git dependency: `origin/main` `fe6ffd5c` plus `theorem-workbench-host` (draft Theoremrs/Theorem-UI#226, not yet on main) |
| Theorem (product server, `theorem-ide-host`) | `2397ef6b` |
| T3 Code reference | `f6c4ee5e` |
| Ladybird engine | 2026.49.1 |
| GPUI family | gpui-kit 0.12.0, gpui-pre 0.3.15 (vendored), Rust 1.100.0 |
| Integration head (1.1) | `862e8ccb` |
| Terminal slices (1.2) | `e8326a2d`, `d7b396fd`, `34a16963`, `6ca578c4`, `d42e36ea`, `8807f25c` (checked at `8807f25c`) |
| DL-AT-15 fix | `e026244f` |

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

**DL-AT-15, fixed in `e026244f`.** It failed with `ProcessCrashed("Ladybird
supervisor not running")`. `open_live_ladybird_page` goes through the zero-copy
Hub (`526a74f8`), but `eval_live_page_js` still required the retired
supervisor.

- **Why script evaluation could not move onto the Hub.** The Hub IPC has no
  script or eval message, either in 2026.49.1 (installed) or in 2026.50.2 (the
  latest release, 2026-12-13). The only script path is WebDriver, and that
  changes the page (`navigator.webdriver`).
- **The fix.**
  - On the Hub, `eval_live_page_js` refuses with 501 and names the
    accessibility tree as the way to read the page.
  - The test's page writes its own script state, `performance.timeOrigin`,
    into an element.
  - DL-AT-15 reads that element through the accessibility tree at each stage.
    The page is the same live document only if the origin is unchanged.
  - Positive control: re-opening the URL fetches again and changes the
    origin.
- **Results.**
  - `--features ladybird-presence --test ui`: 75 passed, 0 failed, 4 ignored.
  - `ladybird_presence_ui` with `PLATINUM_THEO_RUNE_BIN`: 3/3.
  - Mutation: with the Hub refusal removed, DL-AT-15 fails.
- **Ladybird 2026.50.2.** Updating the fork would not help. It also changes
  the Hub protocol: new messages are inserted, and the signatures of
  `view_perform_accessibility_action` and `view_set_display_metadata` change.
  `hub_macos.rs` hard-codes positional message IDs, so an upgrade is a
  protocol migration, tracked separately.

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
| Pane unit tests (root, keys, cells, source) | `cargo test --locked -p platinum-desktop --lib shared_terminal` | 17/17 at `8807f25c` |
| Shared host crate (Theorem-UI `terminal/`) | `cargo test --workspace` (and `cargo check --target wasm32-unknown-unknown --lib`) | 2361 passed, 0 failed; baseline at `fe6ffd5c` was 2350/0; wasm check passes |
| Platinum suites after the move | `cargo test --locked -p platinum-desktop -p platinum-theorem --no-fail-fast`; clippy `-D warnings` | 197 passed, 0 failed, 11 ignored; clippy clean |
| Live, after the move | both `--ignored` live suites above, against `theorem-ide-host` from `2397ef6b` | 2/2 and 2/2 |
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
| `route_key` ignores the positional chord (Theorem-UI) | `a_positional_chord_wins_only_when_the_workbench_takes_it` |
| The pane draws with a fixed theme | `a_theme_change_recolours_a_running_programs_output` |
| Syntax highlighting ignored | `code_takes_the_theme_highlighting_and_falls_back_to_its_hues` |

### Decisions and limitations

- **One palette and key path for both hosts (owner-approved, 2026-12-14).**
  - **The crate.** Palette roles, their derivations (ANSI, the core `Theme`, VT
    colours) and keystroke routing are in Theorem-UI's `theorem-workbench-host`.
  - **The web root.** It uses the crate with no behaviour change.
  - **Platinum.** It keeps only GPUI adapters:
    - a GPUI keystroke becomes the shared inputs (`keys.rs`);
    - a cell becomes GPUI text runs (`cells.rs`).
  - **Pin.** Platinum pins the crate at `bc08f422`, which is on the draft
    branch. Re-pin to Theorem-UI main once #226 merges.
- **Colours come from the GPUI theme.** The theme fills the workbench's roles:
  - text and surfaces, state, the caret and links;
  - its ANSI hues and their light variants;
  - its syntax highlighting, falling back to the hues.

  The shared crate derives the rest, as it does for the web terminal.
- **Correction: a theme change reaches running programs.** The earlier note
  said a running program's palette is fixed when the pane is registered. That
  was wrong. The process pane reads the workbench theme at every draw, so the
  change shows at the next frame. `a_theme_change_recolours_a_running_programs_output`
  holds this.
- **Not yet implemented.**
  - IME composition (through `EntityInputHandler`) and dead keys.
  - Parsing the `terminal.updated` program reports.
- **Herdr is out of scope (owner decision, 2026-12-14).**
  - **What changed.** Herdr will not be qualified. ACP will replace it. This
    amends the scope of PUW-AT-045 and PUW-AT-048; it is not a test result.
  - **Current behaviour.** Launching under Herdr is refused
    (`terminal_protocol_unsupported`), and no shell stands in.
  - **What stays.** The ACP replacement is separate work, and the refusal
    stays until it lands.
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
  - **PUW-AT-043:**
    - Done: the palette and key routing are no longer duplicated.
    - Not run: the web build and mount from the same sources, and the
      shared-crate negative control.
  - **PUW-AT-044:** web parity, the vim/tmux key matrix, selection and search,
    and injected gaps measured against an independent oracle.
  - **PUW-AT-045:**
    - Not run: the web cross-client, restart while the host stays alive, host
      loss, stale epoch and the wrong environment.
    - Herdr is out of scope (above).
    - **The web cross-client** is Theorem-UI's browser terminal: the wasm
      build of the same crates, mounted in the Theorem web app. The case
      requires native Platinum and that web terminal to attach to the same host
      session, and to agree on the program and byte offsets.
  - **PUW-AT-046:** agent claim and human takeover against an independent
    command counter, the read-only mirror, and lost acknowledgements.
  - **PUW-AT-047:** the agent terminal, appearance overrides, and human
    visual verification.
  - **PUW-AT-048 (blocked):**
    - Migration and retirement are blocked on PUW-AT-045's web cross-client
      qualification and on a copied-profile migration rehearsal.
    - Herdr no longer gates it.
    - The legacy `TerminalRegistry` and `terminal_view.rs` are not retired.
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

- Merging Theoremrs/Theorem-UI#226. After it merges, Platinum re-pins to
  Theorem-UI main.
- The qualification environment for the web cross-client: a Theorem web
  build mounting the terminal against the same host. PUW-048 depends on it.
- Whether to migrate the Hub to Ladybird 2026.50.2. This is a protocol
  migration and is not needed for DL-AT-15.
- Signing credentials and a release candidate decision, which are out of
  scope here.
