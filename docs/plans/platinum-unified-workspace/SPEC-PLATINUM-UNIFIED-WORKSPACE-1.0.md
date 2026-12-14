# Platinum Unified Workspace 1.0 — revision 2

**Specification ID:** `SPEC-PLATINUM-UNIFIED-WORKSPACE-1.0`  
**Revision:** 2 — Shared terminal convergence (owner direction, December 13, 2026). All five product milestone labels and original IDs retained; this revision supersedes the terminal implementation choices of revision 1.  
**Status:** Proposed for owner approval; implementation and conformance not assessed  
**Date:** 2026-12-13 (America/Detroit)  
**Primary repository:** [Theoremrs/Platinum](https://github.com/Theoremrs/Platinum) (`apps/platinum-desktop/`)  
**Related owners:** Theorem, RustyRed, Theorem-UI, Ladybird, existing Theo/Rune runtime  
**Delivery:** Platinum product milestones 1.1–1.5; these are proposed release labels, not a requirement to change all Cargo versions.  
**Companions:** [Technical requirements](TECHNICAL-REQUIREMENTS.md) · [Implementation plan and acceptance](PLAN-AND-ACCEPTANCE.md) · [Source manifest](SOURCE-MANIFEST.json) · [Machine-readable checklist](acceptance-checklist.json)

## 1. Product intent

Make Platinum the native environment in which a person and their Theorem agent can work together across conversations, repositories, applications, web pages, terminals, documents, graphs and artifacts. The product must be useful enough to replace T3 Code in ordinary engineering work before its wider extensibility becomes a release dependency.

T3 is the functional and interaction reference, not the production orchestration service or a required visual clone. Ladybird is the embedded browser engine for the new desktop; GPUI Kit owns native composition. Theorem owns agent execution and canonical operational semantics. The Design Lab is the permanent environment for expressing, testing and revising appearance. Theo is a continuing participant in the shared environment, not an alternative agent runtime or decorative status dashboard.

**The intended experience:** I open Platinum on the work I was doing, choose an existing agent thread or start one, review and edit real files, use a terminal, and inspect a live browser preview. My agent and I can refer to the same selected element, source line, graph node or artifact. Changing the arrangement, theme, focused surface or model does not destroy the work. When I return, the application restores what can actually be restored and explains anything it cannot.

### 1.1 Product milestones

| Release | Intended outcome | Release gate |
| --- | --- | --- |
| **1.1 — Consolidation** | Native desktop, Ladybird, Design Lab and Graph Workbench coexist | One integrated source line and installable local candidate, reachable surfaces, preserved behavior, compatible dependency and state ownership, both build profiles verified. |
| **1.2 — Engineering workspace** | Replace T3 for ordinary multi-repository development | Shared Theorem-UI Rust terminal in GPUI, canonical host session binding, independent-client parity evaluation, real Theorem engineering workflows, review/edit/test/feedback cycle and owner dogfooding. |
| **1.3 — Collaborative browsing** | Human and agent inspect and operate the same live browser | Real shared preview, selection, annotation, input handoff, browser continuity, safe navigation and recovery. |
| **1.4 — Design closeout** | One coherent visual and interaction language | All major product roles adopt the existing Design IR, real captures, accessible interaction, continuity under changes and explicit human visual approval. |
| **1.5 — Unified environment** | Native applications, artifacts, agents and Theo participate through shared operational contracts | Distinct real surfaces plus an independently authored contribution work through the same identity, selection, observation, action and lifecycle contracts. |

This is a delivery sequence, not five independent rewrites. Begin adopting shared visual primitives and the browser lifecycle in 1.1; develop later work in isolated branches where dependencies permit. No later milestone may weaken an earlier mandatory gate. Do not hold the ordinary engineering workspace hostage to complete general-purpose artifact, CAD or world support.

## 2. Existing authority and scope reconciliation

This specification is a forward-looking integration program, not a replacement for the earlier feature specifications. Preserve their existing IDs and acceptance histories. Earlier requirements remain applicable to the surfaces and release configurations they govern unless an approved amendment explicitly changes them.

- `SPEC-PLATINUM-DESKTOP-1.0` (Layer 1, Pass 4): native desktop, T3 inventory, state, scoped settings, provider/environment handling, terminal and review. Retain the browser-free build and its dependency checks.
- `SPEC-PLATINUM-THEO-LADYBIRD-1.0` (Pass 5): browser rendering and isolation, live page continuity, lease safety, Xanadu, programmable Theo and owner-fenced actions. Retain all applicable PTL-AT cases.
- `SPEC-THEOREM-DESIGN-LAB-1.0`: design language, Pattern Language, custom GPU passes, material evidence, preview/restore and cross-renderer projection. Keep its complete conformance process; a successful visual migration is not an independent certification of all Pattern Language functionality.
- Graph Workbench Mental Model Amendment 1.0 and PR #32: retain its deterministic cold-start calculation and live run-steering journeys, original acceptance IDs, evidence semantics and unified canvas. Reconcile actual branch contents at S0.
- Theorem Product Shell and Operations 1.0, CDF 1.1 amendment, and Theorem Code 1.0: carry forward applicable T3 workflow and owner obligations. Web-only framework, editor and route requirements remain with their original consumers, not literal instructions to import their renderer into native Platinum.
- Theorem-UI terminal workbench (`terminal/`) and Theorem IDE host terminal contracts: reuse the existing terminal implementation and process authority as required by D10 and §7.4. Retain terminal/IDE behavioral and appearance requirements; the prior Platinum standalone PTY implementation is a migration source, not a permanent competing owner.
- Theorem-UI Semantic Design 1.1: use common meaning, role vocabulary, readable hierarchy and interaction continuity; retain the native/web implementation distinction. No reintroduction of retired Theorem Web or AGPUI applications. Existing semantic action conventions may be reused without reviving an old renderer.

Any conflicting historical storage, engine or UI decision is reconciled against the current owner-approved specification, not by resurrecting an older implementation. In particular, historical root `frame`/Servo and `.RR` assumptions do not authorize a new dependency or storage migration in the native workspace. Do not destroy legacy profiles or other working builds. Theorem's ongoing RustyRed refactor is consumed through versioned owner contracts, not coupled to this desktop release by direct private-schema access.

## 3. Source baseline and known gaps

Read-only GitHub inspection on December 13, 2026 rechecked the combined branch comparison, Cargo manifest, native parity inventory, README and Design Lab verification ledger. Historical PR and Ladybird source observations come from the preceding repository investigation. The source manifest distinguishes these observations from parent design proposals. No local worktrees, live app, native test suites or renderer benchmarks were executed while preparing this specification.

| Evidence | Implication |
| --- | --- |
| `main` at `1c488f5c8de5a53a76ff4e09b5d67fcf4993be94`; combined at `b9b43f2002ccaebbca09fce91fea283fbb5b05d7`, 166 ahead, 0 behind. | Prefer the combined branch as integration candidate, subject to local reconciliation. |
| Graph Workbench branch `gemini/platinum-mental-modeling-e2e-20261210` diverges from combined: 12 ahead, 166 behind, common base at the inspected `main`. PR #32's previously inspected head was `72d0758f29d74e5b28a3d57594049bcec1a2b4a8`. | Reconcile shared workbench composition and state, preserve both sets of tests; verify the current graph head before choosing an actual merge. |
| `platinum-core::parity` pins T3 `f6c4ee5e39181f11af4b1154c89312e40b581d75`. Its entries are dispositions, not verified feature-completion statuses. | Retain the pin and inventory, add independently reviewed workflow coverage and a separately pinned current-upstream delta. |
| README explicitly says its T3 oracle test replays assistant text, not two independent clients exercising approvals, tools, cancellation or reconnect. | Existing smoke proof remains useful but insufficient for 1.2. |
| `ladybird-presence` is opt-in; combined ledger records direct `IOSurface` presentation in mounted `PresenceBrowserView` at `a273581`, with crop/lease mutation controls. Earlier Pass 5 component ledger describes a CPU fallback on stock GPUI. | Preserve qualified direct path and distinguish the later combined evidence from older fallback evidence. Do not rebuild a functioning bridge. |
| Combined GPUI patch combines custom rendering, backdrop and buffer metadata/release. External imported surfaces deliberately cannot be sampled by backdrop glass. | Keep one patch family, explicit backend ownership and safe material fallback. |
| README identifies two rich role consumers (composer and sidebar); remaining roles primarily use palette projection. | Extend actual workbench use of Design IR, not another theme store or a specimen-only redesign. |
| Design ledger reports the Ladybird theme/lease continuity test; separate active-model-run appearance test remains not run. Onscreen present timing was blocked by locked/sleeping display. | Run both on the integrated candidate; do not promote prior offscreen evidence to full visual acceptance. |
| Platinum currently has a separate `TerminalRegistry` using `portable-pty` and `vt100`, with native `TerminalView` input/rendering; its existing app-owned sessions end on app exit. | Replace the production terminal stack with the shared Theorem-UI client crates and Theorem IDE host authority. Preserve existing behavior and identify legacy sessions accurately during migration. Do not equate the lifetime of a view, application, host, or Herdr core. |
| Theorem-UI at `fec1b704316c4cad3c9a991ec7b99083db3a25de` contains browser-independent `theorem-workbench-vt` and `theorem-workbench-process`, while its top-level `theorem-terminal` mounts Ratatui via Ratzilla DOM/WASM. Theorem main IDE host `terminal.rs` owns native and Herdr backends, absolute byte offsets, epochs, client attachments and input claims. | Native integration should reuse Rust behavior and draw it in GPUI, with actual host effects. Do not embed the web app as a terminal or fork the VT engine. See the additional source register in §7.4 and manifest. |
| Current production Theorem routes and local checkout versions may differ from historical live and loopback tests. | Pin both sides and check actual live route contracts before closing product gates. |

The repository currently contains both a legacy root browser and the isolated native workspace. The new workspace is the implementation target. Its exact shipping profile and compatibility policy must be recorded at S0. Build isolation does not mean the shipping app should force the user to open a separate browser application.

## 4. Binding decisions proposed for approval

**D1 — Integrate before expanding.** Use the combined branch's native workspace and reconcile #32 by behavior. No replacement shell, new central thread store, replacement browser adapter, new global design system or second panel tree. A scoped adapter is allowed when a real missing contract is demonstrated.

**D2 — T3 parity is a user-workflow obligation.** Reuse useful MIT-licensed T3 code and tests where compatible, with a source/provenance record. Port interaction behavior into GPUI rather than embed the T3 Electron/web shell or run its server in production. T3's closed panel kinds do not become Platinum's permanent extension boundary. Evaluate independently running pinned reference and candidate, not only transcript fixtures.

**D3 — Two supported builds, one application architecture.** Keep the existing default browser-free Layer 1 build and its explicit non-dependency checks. Qualify a browser-enabled product distribution using the existing feature seam (or an explicitly reconciled equivalent). Proposed product default after 1.3 qualification is the browser-enabled distributable, not a change to the Cargo default feature set. Until then, ship or test only what is verified. No hidden permanent feature flag for a capability advertised in a release. Preserve legacy data and explain supported migration/rollback. Do not automatically retire the root Servo application or import all its data in this spec.

**D4 — Resource ownership and presentation are separate.** A thread, run, repository, document, terminal, page, artifact or agent survives a placement being hidden, moved or restyled according to its declared lifetime. Closing a view is not a stop, delete, logout or new execution. A resource reference identifies a target; it confers no authority. Never move an operation to a different environment or account silently.

**D5 — Browser interaction is first-class.** Make a live page usable as a native workspace surface with real input and meaningful semantic observations. Preserve browser process, origin and profile isolation. Bind actions to a current observation, stable session/page, generation, permission and control lease. Theorem's agent can subscribe to relevant changes instead of polling screenshots; when semantic coverage is partial, say so and use authorized alternatives. Never imply that a WebDriver screenshot or DOM dump alone establishes an agent-operable native surface.

**D6 — Cohesion through the existing Design IR.** Reuse AppearanceStore, theme bridge, Design Lab, role recipes, Pattern Language and renderer adapters. Preserve the approved continuous ground, compact contextual chrome, stable bottom composer and semantic color/state distinctions. Extend rich material/geometry only where the role benefits. Native and web may realize equivalent roles differently. Do not require pixel-identical renderers or make a design taste score an acceptance oracle.

**D7 — Native operational contracts first.** Reuse Theorem's existing operation, resource, event, document, run, Xanadu and authority owners. Model-visible operations and human controls project the same semantics. A capability may expose observation streams, subscriptions and retained state in addition to ordinary request/result operations. Do not implement a literal OS, a universal filesystem mount, a second event bus or an MCP-only tool catalog. MCP can remain an external projection.

**D8 — Theo shares identity, not unbounded agency.** Preserve canonical agent identity, figure revisions, sandboxed authored forms, activity arbitration, quiet presence and explicit responsibility acceptance. An animation does not prove work succeeded. Human editing or exploring does not automatically authorize observation, background work, model calls or intervention. Keep known legacy Luau behavior catalog import and Rune compatibility within supported contracts.

**D9 — Evidence before release.** All required acceptance scenarios must be exercised at their declared boundary. Component/fixture, mounted native, real external owner, real GPU and human experience evidence are distinct. A missing dependency is blocked, not pass. Preserve original criteria and evidence; the new acceptance IDs supplement, not replace them. A failing mandatory case cannot be offset by an overall test count or score.

**D10 — One shared terminal implementation.** The owner explicitly directs reuse of Theorem-UI’s mature Rust terminal in Platinum. Reuse its actual source, including the VT/input and process-pane behavior, and converge on the existing Theorem IDE host terminal authority. Retain the native GPUI shell and layout. Do not maintain parallel VT parsers, independent key encoders, duplicated terminal-pane state machines or a competing Platinum PTY owner after cutover. Shared crates may be extracted at the existing browser-independent boundary; both products must consume the same versioned source. This direction amends the earlier standalone-terminal choice, not the browser-free build or resource-lifetime guarantees. See §7.4 and PUW-043–048.

## 5. Architecture and ownership

```text
                 Platinum — GPUI native shell
   navigation | conversation + composer | workspace placements
       code / review   browser   graph   documents / artifacts
                 shared targeting + focus + receipts
                    Theo presence / instruments
                              |
      existing Theorem client, operation and event adapters
                              |
       Theorem: agent / run / resource / program / authorization
                     |                   |
              RustyRed owners       local/remote hosts
                                     Git / PTY / files

      Ladybird process owner ── leased frame + input/events ── GPUI
      Design Lab/AppearanceStore ── resolved role recipes ── GPUI
```

This diagram describes responsibilities, not a mandate for new service processes or a new type for every box. Local resources that Platinum actually owns may stay local. Remote resources must be operated by their actual host. Theorem owns durable semantics and admission where its contracts govern them; the browser owns page execution and browser state.

| Concern | Existing starting owner/seam | Boundary |
| --- | --- | --- |
| Workspace presentation | `WorkbenchView`, `DesktopController`, existing GPUI Kit dock, `PanelLayoutStore` | One placement registry; resource identity separate from mounted view identity. |
| Thread and draft | `ThreadCatalog`, `StreamProjector`, `DraftStore`, Theorem chat owner | Stable thread/run IDs, event cursor, captured recipient and acknowledged effects. |
| Settings and appearance | `SettingsStore`, `AppearanceStore`, `theme_bridge`, `design_paint::RoleSurface` | Scope, inherited values, revision, preview/activate/restore, backend fallback. |
| SCM and execution | `ScmService`, existing document/environment owners, Theorem IDE host | Local Git may be local; remote operations must resolve remote owner. Never fabricate run attribution. |
| Terminal | Shared `theorem-workbench-vt`, `theorem-workbench-process`, relevant portable agent-terminal code; Theorem IDE host `TerminalRegistry` (native/Herdr) | Host owns processes, binding, output journal and input claims. Shared client code owns screen projection and pane interaction; GPUI owns pixels, input delivery, placement and native focus. The Platinum registry is legacy migration-only until retired. |
| Browser | `platinum-ladybird`, `PresenceBrowserView`, browser continuity registry, vendored shared-surface GPUI bridge | Stable page identity, origin/profile authority, observation generation, reader leases, human/agent input control. |
| Graph | PR #32's real graph canvas and execution/steering owners, existing program/resource/run services | Graph presentation is not a competing scheduler or task truth. A deterministic calculation may have a local owner; real agent runs use Theorem. |
| Documents, objects and artifacts | existing Theorem document/object/program/artifact owners and client projections | Immutable revision and live/pinned ref distinctions; mounted instance does not own source or execution. |
| Theo | `platinum-theo`, `crates/{theo,presence,companion}`, Rune bridge | Agent/behavior/runtime/presentation identities independent; scoped signals and controlled activation. |
| Semantic participation | existing actions, native operations, events, typed refs, Xanadu selectors/annotations and receipts | Extend these; use one documented contract for observe/subscribe/act/verify without replacing canonical owners. |

## 6. Platinum 1.1 — consolidation

Start with a read-only inventory of local and remote branches and worktrees, dirty changes, source pins, crate/renderer provenance and test evidence. Include the terminal dependency closure and current host routes (§7.4); protect the current terminal with characterization tests. Prepare the shared native integration during 1.1 without making a second terminal available in the product; complete cutover before 1.2 acceptance. Preserve ongoing agents' work; use an isolated integration worktree. Freeze reference captures before modifications. Identify which of #30, #31 and #32 are already included by ancestry or equivalent patches. Do not reapply entire branches blindly.

Reconcile `workbench.rs`, controller, surface registration, composer ownership, navigation, design roles, graph placements, browser and appearance dependencies. Keep a single GPUI 0.12.0 / gpui-pre 0.3.15 family at the observed baseline until a separately justified upgrade. Preserve the merged renderer contract: buffer orientation, alpha, content crop, bounds, clipping, reader release after GPU completion, custom pass ordering, backdrop exclusion, readable fallback and bounded resources. Carry generated shader ABI copies consistently; no duplicate patched GPUI version inside the same native binary.

A person can open Code/Agent, graph, browser, settings and Design Lab in the same launched browser-enabled application. The original graph journeys and browser detach/mirror cases must remain reachable. Switch between surfaces while a real run, draft and terminal remain live. A failed browser launch cannot disable the editor or leave an unexplained blank panel.

Retain existing browser-free default packaging and a separate feature-enabled build. Qualify install/launch/restart with explicit local signing policy; verify distribution signing/notarization only when authorized credentials and tools exist. Make engine-version mismatch, missing executable and unsupported host visible. Preserve profile state and existing fallback. Record the combined source and acceptance evidence instead of merging based on branch summaries. **Do not automatically merge PRs or deploy.**

**Exit:** all 1.1 ATDD cases plus applicable parent regressions on the exact integrated candidate. A browser-free success does not count for a browser-enabled gate.

## 7. Platinum 1.2 — engineering workspace

### 7.1 Parity inventory and adoption

Preserve the original T3 pin as a reproducible reference. At S0 inspect the current upstream T3 source and version, then freeze a second pin, feature inventory, source/notice ledger and supported comparison scenarios. Do not assert that the current upstream is already fully inventoried. For each workflow record upstream evidence, native route, actual owner, disposition, requirement/test ID and observed status. Required, adapted, deferred and not applicable are separate from passed, failed, blocked and not run.

| Area | Scope for engineering release |
| --- | --- |
| Projects and threads | Multi-root projects, environment grouping, search, pins, archive/restore/delete distinction, read/attention/working state, switching and retained drafts. |
| Composer and timeline | Attachments, file/range references, IME, voice capture, Markdown and structured outputs, tools, plans, questions, approvals, subagents, meaningful error/retry and unknown rich parts. |
| Settings and setup | Coherent General/Appearance/Chat/Diffs/PRs/Keybindings/Voice and applicable provider/environment/project pages; real scope/reset, onboarding, provider account distinctions and recovery. |
| Models and permissions | Account/model/effort/capability selection, explicit supported continuation, approval and cancellation. No unapproved fallback or duplicate sends. |
| Code and review | Real editable source, file navigation, staged/unstaged/branch/run differences, diff tabs, line/range feedback, saved changes, independent Git verification, conflict recovery. |
| Git and worktrees | Real branch/worktree identity, hunk stage/unstage, commit, discard guards, multi-repo isolation, provider-aware PR review and CI inspection with explicit publish operations. |
| Terminal and environment | Shared Theorem-UI Rust process and agent-terminal behavior mounted natively; real Theorem host native/Herdr bindings, retained sessions when panes close, cross-client attach/replay, machine/environment setup and truthful lifetime. |
| Panels and extension | Resize, split, tabs, close/reopen, reveal, overflow, keyboard navigation, registered unfamiliar panels and preserved unknown placements. |
| Agent coordination | See and steer authorized subagents, side threads/delegation, actual run state, stop and reattach. Unsupported provider capabilities remain explicit. |
| Browser preview | Basic real live project preview in 1.2; shared element selection/control and browsing closeout in 1.3. |
| Additional logistics | Device visibility, supported host setup, workflows/schedules through existing owners. Full mobile emulator support, upstream commercial relay and unrelated infrastructure remain out of Layer 1 scope; report as deferred/not applicable, never full upstream parity. |

Make parity assess observable behavior, not aesthetic copying or feature counts. Use T3's useful interaction patterns while preserving the existing native composer, context, graph, accepted terminal appearance and richer Theorem semantics. The terminal implementation itself converges under D10; preserving experience is not a mandate to preserve duplicate code. Prioritize the daily workflow over installing every possible provider.

### 7.2 Central engineering journey

Open a project containing two real checkouts. Choose a supported agent/account, start a thread and submit a scoped request. Observe tool/plan activity, an approval or question, and a resulting attributable change. Open the exact run diff alongside the working source. Make an independent human correction, save it, and verify it updates the live Git diff without changing the historical run snapshot. Run a check in the integrated terminal. Select a source range and attach it to the originating draft, then explicitly submit feedback. Switch projects/threads, inspect a side thread and reconnect. Return to the same intended state. Show a real preview of the development server when relevant. Exercise failure, cancellation and refused/stale actions as well as success.

No ambiguity between local and remote paths, run changes and unrelated user work, or active and archived threads. A terminal panel closing does not terminate the process. A local PTY cannot be represented as durable beyond its actual host lifetime. Closing Platinum must not kill a terminal merely because its view detached; test whether the authorized host survives independently. A legacy Platinum-owned in-process PTY ends with that owner. For durable native-host or Herdr sessions, prove reattachment against the real owner; never infer survival from saved metadata.

### 7.3 Comparative evidence and adoption

Run the pinned T3 client/server and the actual mounted Platinum client independently on equivalent isolated repositories and deterministic comparable event scenarios. Compare outcomes, target identities, approval/refusal semantics, work state, recoverability and interaction steps. Preserve the existing replay test as a smoke check. Do not require the same LLM prose or event wire shape. Use actual Theorem backend and at least one authorized real provider run for the final product witness; do not treat a loopback server as full backend parity. If provider access is unavailable, report blocked.

Proposed dogfood gate: owner completes at least five genuine engineering sessions across at least three days, including multi-repo work, review/edit/test, terminal continuity, settings/account use and reconnect. Log real interruptions and occasions where T3 or another app was needed. Require owner sign-off that Platinum can replace T3 for this declared daily scope; the duration/count are proposed acceptance minima, not evidence already gathered. Track comparable typing, pane switching, streaming and review responsiveness, RSS and cold start; preapprove budgets before grading.

**Exit:** mandatory 1.2 workflow cases, including the six terminal-convergence cases PUW-AT-043–048, original native parity regressions (mapped to the new real consumers), independently running T3 comparison, and owner dogfood approval. Do not claim complete parity with every upstream T3 feature.

### 7.4 Shared terminal convergence — binding implementation amendment

**Intent.** Theorem-UI already has the more advanced Rust terminal/workbench stack. Bring that terminal into Platinum, not another look-alike implementation. There are two related experiences: the interactive shell/process pane and the agent terminal (conversation, tool/command output and prompt/actions). Reuse the former end-to-end and the latter's relevant portable rendering and interaction logic, preserving Platinum's existing primary composer and canonical Theorem conversation. Do not confuse command-output playback with a live PTY; a transcript block must not acquire shell-write authority.

#### 7.4.1 Source evidence and seam

The following are source observations from December 13, 2026, not executed builds. The web files are read at `fec1b704316c4cad3c9a991ec7b99083db3a25de`; the Platinum files at `b9b43f2002ccaebbca09fce91fea283fbb5b05d7` (terminal view also read on the combined ref). The Theorem host file was read at `main`, with its blob identity recorded in the source manifest; pin the host commit at S0.

| Source | Observed responsibility / disposition |
| --- | --- |
| [Theorem-UI `terminal/Cargo.toml`](https://github.com/Theoremrs/Theorem-UI/blob/fec1b704316c4cad3c9a991ec7b99083db3a25de/terminal/Cargo.toml) and [`terminal/src/lib.rs`](https://github.com/Theoremrs/Theorem-UI/blob/fec1b704316c4cad3c9a991ec7b99083db3a25de/terminal/src/lib.rs) | Ratatui 0.30.1 / Ratzilla DOM / wasm-bindgen top-level agent terminal; web host owns thread binding and sends actions/state. Extract portable logic where necessary, rather than depending on the DOM/JS frame loop. |
| [`workbench-vt`](https://github.com/Theoremrs/Theorem-UI/tree/fec1b704316c4cad3c9a991ec7b99083db3a25de/terminal/crates/workbench-vt) | Network/browser-independent `Screen`, vt100 0.16.2, tui-term, terminput: ordered byte offsets, gap/reset, selection, search, cursor/mode state, terminal query replies, key/mouse/focus/paste encoders and Ratatui view. Use as the shared terminal projection, not a reference to reimplement. |
| [`workbench-process`](https://github.com/Theoremrs/Theorem-UI/tree/fec1b704316c4cad3c9a991ec7b99083db3a25de/terminal/crates/workbench-process) | ProcessPanel attaches/opens/detaches through effects, explicit end action, agent input claim/release and human hand-back; uses workbench-core Panel update/view/semantics and workbench-text. Reuse the state machine and its relevant dependencies. |
| [`terminal/src/workbench.rs`](https://github.com/Theoremrs/Theorem-UI/blob/fec1b704316c4cad3c9a991ec7b99083db3a25de/terminal/src/workbench.rs) | Rust workbench core mounted via browser-specific WorkbenchHandle; shows the typed host/effect/message and theme boundary. Native adapter must bind those semantics to GPUI, not introduce a second dock or layout owner. |
| [Theorem IDE host terminal](https://github.com/Theoremrs/Theorem/blob/main/apps/theorem-ide-host/src/terminal.rs) | Existing host registry with native portable-pty and Herdr attach-stream backends; bounded log, absolute offsets, binding/epoch, formatted repaint, attachments, input claims, explicit kill. Reuse host or its extracted existing implementation; do not launch a duplicate PTY. |
| [Platinum `terminal_view.rs`](https://github.com/Theoremrs/Platinum/blob/integration/design-lab-ladybird-combined/apps/platinum-desktop/crates/platinum-desktop/src/terminal_view.rs) and [`platinum-theorem/src/terminal.rs`](https://github.com/Theoremrs/Platinum/blob/b9b43f2002ccaebbca09fce91fea283fbb5b05d7/apps/platinum-desktop/crates/platinum-theorem/src/terminal.rs) | Current separate GPUI input handling, screen snapshots, portable-pty registry. Characterize existing behavior; adapt the native view/controller into a thin shared-client host; retire duplicated implementation at cutover. |

#### 7.4.2 Target architecture

```text
  Theorem-UI (Ratzilla DOM / WASM)       Platinum (native GPUI)
            web host                      native host adapter
                 \                        /
     shared Rust terminal client + process-pane semantics
     workbench-vt / workbench-process / relevant portable core
     ordered bytes -> Screen -> Ratatui cells + semantic actions
                          |
          existing scoped workspace/terminal host protocol
                          |
              Theorem IDE host TerminalRegistry
               /                           \
          native PTY                  Herdr session
```

The shared crate is one source of implementation, not one globally shared mutable UI instance. Each presentation may have its own scrollback position, selection and layout; each attaches to the actual owner's stable terminal binding and generation. The host's screen/log are the authoritative output/recovery basis. The shared client screen is a projection, not a second process. Reuse owner-issued environment, workspace, terminal, attachment/view, epoch/generation, offset and input IDs. Map existing Platinum identities explicitly; do not use tab labels or indices as process addresses.

- **Shared source:** start with `terminal/crates/workbench-vt` and `workbench-process` plus their actual dependency closure. Both apps must consume the same canonical Rust implementation from one versioned source location. At S0 choose a pinned workspace/path/Git dependency or extraction into a shared repository/crate within existing ownership; avoid a source copy that drifts. Reuse existing license notices and native-compatible lockfile versions. No requirement to publish crates publicly or migrate all of the web IDE. If web-only types are mixed with portable behavior, move the narrow portable portion behind existing host ports while preserving web exports and tests. `workbench-core` may be used as the minimum actual panel context/effect machinery; do not mount its complete dock inside GPUI's dock.
- **Native projection:** render shared Ratatui cell buffers or the shared view's equivalent typed output through GPUI, with faithful glyph clusters, cell widths, colors/modifiers, selection, cursor and clipping. Keep existing native panel chrome, keyboard focus, IME, resize and clipboard integration as host adapters. Use shared key/mouse/paste/focus encoders; preserve query replies with one authorized reply writer (not once per mirror). Render shared agent-terminal transcript/actions and command cells through portable code where applicable, adapting browser-specific transport rather than reproducing logic. No Ratzilla DOM, WebAssembly or embedded Ladybird required for the normal terminal; both Platinum build profiles must work. Do not use screenshot streaming as the terminal.
- **Process owner:** use the existing Theorem IDE host's native and Herdr routes, including local host setup where necessary, via the existing environment/connection machinery. Never silently replace remote with local. Establish actual start/open/adopt/attach/resize/stop, run binding, byte-stream, input claim and error contracts; map effects to owner acknowledgments. Distinguish host-owned sessions from agent conversation threads and shell placement. One process per binding; multiple clients attach rather than spawn. Prefer launching a supported local host, or sharing the exact host implementation if existing transport requires in-process use. A new Platinum-only registry is not permitted. Native host survival across Platinum exit is conditional on actual host lifetime; only supported durable Herdr sessions may claim Herdr continuity.
- **Live shared control:** use the same `ProcessPanel` control behavior, including human takeover, agent claim/release/hand-back, generation fencing, input idempotency and explicit end. Read-only second views cannot write or respond to terminal queries. Coalesce observations, bound byte logs/replay and surface gaps; restore from actual host formatted snapshot and offset or mark history unavailable. Handle resize/scroll/selection separately; only the authorized controlling viewport may change PTY geometry according to the existing owner policy. Output is untrusted data, not instructions or permission to run commands. No raw secret-filled scrollback in general prompt/context or telemetry.
- **Appearance:** preserve Theorem-UI's accepted terminal aesthetic, semantic color roles, ANSI palettes, cursor and typography and its application/workspace/pane overrides. The web appearance resolver currently has TypeScript pieces; do not claim these are already portable Rust. Share the existing resolved palette/override schema and tested fixtures, reusing or extracting derivation where appropriate, and map it to Platinum AppearanceStore/Design IR without a second theme authority. Explicit per-pane overrides and unknown values survive; native metrics can differ without losing semantic color, readability or behavior. Preserve the stable bottom composer; terminal placement cannot obscure it.
- **Migration:** protect existing user data, terminal preferences, workspace placements, scrollback exports where actually available, and active sessions. Do not claim an existing Platinum-owned PTY can be adopted by another process without proof. Offer explicit drain/reattach for supported sessions and retain legacy process ownership until explicit end or natural exit; no automatic re-execution. Migrate descriptors idempotently, expose unavailable old sessions truthfully, keep rollback instructions with honest lifetime limits. After qualification remove the legacy production parser/renderer/input logic and PTY registry dependencies/callers that duplicate the shared implementation, not unrelated uses of those libraries. Temporary compatibility code must have a removal condition and cannot be the shipping fallback for missing shared behavior. Update parity inventory, README, packaging, legacy PTD tests and source manifest accordingly.

#### 7.4.3 Delivery and proof

At S0 inventory both clients and real host contracts, pin portable crate graph and licenses, enumerate existing web terminal functions and Platinum regressions, choose shared-source home and verify native compilation. During 1.1 prepare the adapter, preserve existing production paths until an isolated candidate is working. In 1.2 mount the actual shared process pane through GPUI, bind to the real host, prove equivalent terminal interactions on the web and native clients, and qualify the relevant agent terminal/command surfaces. Verify live cross-client attachment/control and actual native/Herdr recovery. Perform migration and retirement only after passing the positive and failure controls. The six new acceptance cases supplement PUW-AT-018 and existing PTD terminal cases; pass all before the daily-use gate. No browser rewrite, no assumption that all top-level WASM code compiles natively unchanged, no new shell emulator. Existing unexercised functionality or unsupported host paths remain named blockers, not silently dropped features.


## 8. Platinum 1.3 — collaborative browsing

Promote the existing Ladybird surface from a presence/browser demonstration into a normal workspace resource. Provide address navigation, back/forward/reload/stop where supported, tab/page switching, appropriate split/dock/detach, persistent profiles, restore, useful error and crash recovery. Qualify a declared site matrix that includes a controlled local preview, a script-heavy app, authenticated flow with authorized test credentials, keyboard/form/IME interaction and download/file-selection behavior or a clearly refused unsupported action. Never bypass site security, CAPTCHAs or authentication restrictions. Compatibility claims apply only to tested workflows and engine revisions.

A local or remote development server is represented by a scoped environment and preview endpoint. `localhost` on a remote machine is not the desktop's localhost. Resolve/forward the endpoint through existing authorized environment facilities; do not scan the network or expose local secrets. Browser preview can be hidden or resized without destroying the underlying page. Restore navigation/history/profile according to the actual engine's capabilities, and disclose state lost on crash rather than pretend a reloaded page retained its DOM.

### 8.1 The collaborative loop

1. Start a real dev server in an authorized checkout and open its preview through the workspace.
2. The person selects a meaningful visible element. Capture a typed page/session/navigation revision and selector with available DOM/accessibility, bounds, relevant style and source evidence. A DOM node does not automatically identify a source file; distinguish verified source maps/links from inferred associations.
3. Attach the selection to the current draft or Xanadu annotation using existing reference/annotation owners. The agent can observe the same target and receive bounded relevant changes while subscribed. A subscription is scoped, revocable, and must not itself start inference or send arbitrary page content to a provider.
4. The agent can inspect, propose or perform permitted interactions through the browser owner, including a safe DOM/semantic action where supported. Display actual authorization and outcome; coordinate actions are fenced against current geometry, scale and observation. The person can take control immediately. A stale target or navigation generation refuses rather than acting on a new page.
5. The agent changes the authorized source, and the preview updates through the real server. Keep the same page where hot reload permits; if reload is necessary record it. Re-resolve or mark old selectors stale, maintain annotation provenance and allow a human correction. Review the actual file change in Code without leaving the thread.

### 8.2 Rendering, privacy and lifecycle

On qualified macOS hardware use the combined direct GPUI surface path for supported IOSurface frames, including explicit subrect, row order, alpha and release lease. Record full-path telemetry; the existence of a zero-copy import is not proof of zero copies through all consumers. The CPU path is an explicit, metered fallback, not silent success. Correct size, clipping, retina input coordinates, occlusion, resize generations, backpressure, multi-reader lease retirement, hidden-idle behavior and process crash/restart are required. Preserve protected external-surface backdrop exclusion; no reading imported pages solely to simulate glass. Use a compatible tint/frost fallback with reason.

Keep browser profiles/origins independent. The host does not reveal page cookies, credential values or secret fields to the agent by default. Explicitly authorize data capture, retained evidence, external transfer and effects. A page or its script has no unrestricted access to host files, other profiles, Theorem resources or privileged operations. Agent actions must respect the effective grant and browser's trusted-user-activation requirements; if a sensitive interaction requires human input, surface the refusal/recovery. User input preempts queued or in-flight agent control at the actual dispatch fence. Return confirmed, refused, cancelled or uncertain status honestly; do not blindly repeat ambiguous external writes.

**Exit:** real browser-enabled installed candidate passes normal navigation and shared live development flow, with live engine, native GPU and owner evidence, fault injection, security regression and human review. Linux shared-buffer contracts may be tested separately; macOS evidence is not Linux acceptance.

## 9. Platinum 1.4 — design closeout

The Design Lab is the implementation instrument, not the only polished surface. Use the existing renderer-neutral Design IR and native adapters. Move appearance out of isolated hard-coded component choices into the appropriate existing role recipe. Maintain compatible previews and saved design revisions. Keep approved fallback/unsupported states truthful. Do not convert every element into a custom shader or impose transparency everywhere.

### 9.1 Shared visual grammar

| Role | Product direction |
| --- | --- |
| Workspace ground | Continuous, expansive, quiet; a canvas can reach the edges where appropriate. Avoid permanent full-width top bar/divider across graph or immersive content. |
| Navigation and thread organization | T3-like interior information hierarchy: clear groups, compact rows, search, meaningful status, predictable keyboard navigation. Use connected proportions and subdued semantic selection, not repeated decorative colored left rails. |
| Composer | Same recognizable instrument at the bottom across conversation, Code, browser, graph and artifacts. Floating squircle/glass where supported; preserve approved text editor and controls, with control/accessory row directly below the writing area. Do not let overlays or terminals cover it. |
| Content surfaces | Code, documents, diffs, web content and artifacts prioritize legibility. Native tabs, browser chrome and editors share spacing, radii, focus and density without repainting third-party pages to match. |
| Controls and status | Common icon family/optical sizing, readable focus, selected/pressed/disabled/pending/error states. Color reinforces meaning; selected state and approval are not communicated by color alone. Preserve the existing restrained oxblood decision and gold Keep register where consistent with role semantics. |
| Popovers, inspection and tools | Contextual near selected targets, accessible by keyboard and pointer; overflow instead of a permanent wall of controls. Keep live activity and meaningful receipts available without dominating the workspace. |
| Theo and graph minimap | Contextual presence, not another dashboard. Quiet when no meaningful activity. The minimap expands into the graph without losing the composer, project or active run. |

Use the existing shipped palette/typography and role vocabulary as the baseline; any new warm-purple/gold treatment is a design candidate, not mandated hex values. Do not gratuitously change typography, native window behavior, or accepted terminal appearance. Native/web presets can share portable semantics and intentionally different renderers. Unsupported web CSS remains recoverable on native round trips.

### 9.2 Role adoption and verification

Inventory workspace ground, navigation, composer, toolbar, row, status, input, content, popover, artifact, presence and terminal/browser host roles. For each declare consuming real component, role parameters, material/geometry/elevation applicability, fallback, focus and contrast semantics. Reuse `RoleSurface` or appropriate existing adapter; an opaque text surface may intentionally consume only some role parameters with a documented reason. A palette-only blanket mapping or a specimen rendering is not complete role adoption.

Compare frozen mounted captures of conversation, Code/diff with terminal, browser/preview, graph/immersive artifact, settings, Design Lab and Theo states. Exercise narrow/wide, light/dark, scale/zoom, reduced motion/transparency, active/inactive window, loading, unavailable, approval and failure. The composer remains reachable and focused text/selection/IME survive. In glass tests use actual native underlay and imported frame controls; sample the former where permitted and refuse the latter. Review color/contrast, spacing, reading measure, clipping, keyboard/screen-reader, UI hierarchy, interaction continuity and performance separately. Use actual device scale and source revision. A pretty render, screenshot similarity score or pass count does not replace owner judgment.

### 9.3 Self-customization witness

Open Design Lab and author or infer a reusable role recipe from an authorized specimen. Inspect alternative fits where evidence is insufficient; preview the candidate on real workspace components, including graph/browser surroundings where applicable, while a draft, terminal, run and browser page remain alive. Cancel and recover; activate an approved revision; restore the previous revision. Verify durable appearance preference and unchanged operational owners. Publish/export via existing supported Pattern Language/design owner operations. If an approval-verifier or live route remains absent, mark that parent obligation blocked; never equate proposal publication with activation. Do not create a second theme authority or duplicate private data in screenshots.

**Exit:** every major surface has explicit role adoption evidence; actual native before/after captures, accessibility, safe materials, continuity and performance gates pass; owner approves the visual experience. Preserve parent Design Lab/Pattern Language tests and unmet obligations separately.

## 10. Platinum 1.5 — unified operational environment

This milestone realizes the Plan 9-inspired direction without constructing a literal OS. Human and agent share a coherent operational world: a page, source buffer, PTY, graph, document, artifact, native app or programmable Theo instrument can expose meaningful state and actions with their real owners. They need not share a renderer or storage format.

### 10.1 Common contract by extension of existing owners

Map the following logical fields into existing APIs at S0. These are semantics, not a mandated new global envelope, registry or bus.

| Facet | Required meaning |
| --- | --- |
| Identity | Owner kind/identity, environment/scope, resource ID, source revision or live ref, placement/view ID independent of resource, observation generation/cursor. |
| Observation | Typed state, meaningful selection, relevant changes, freshness, bounded data, provenance, capability availability and explicit partial coverage. |
| Subscription | Authorized filter, bounded rate/queue, initial snapshot plus cursor, ordered changes or explicit gap/resync, cancellation on scope/view policy. An event does not authorize mutation. |
| Operation | Discoverable semantic operation with typed inputs, expected current revision/observation, authority/effect policy, cancellation and idempotency semantics where applicable. Direct manipulation and agent actions dispatch to the same responsible owner. |
| Result | Actual request/operation identity, applied/refused/failed/uncertain result, before/after observation or owner receipt, resulting revision, continuation. Do not infer success from UI animation. |
| Presentation | Registered role and implementation version, placement, local focus/selection, saved configuration, live/pinned binding; multiple views share the resource without duplicating its run. |

The agent receives an initial authorized context and relevant changes when requested. Do not dump every pointer move, full DOM, raw terminal scrollback or private document into its prompt. Coalesce and bound observations, keep expensive acquisition deliberate, preserve ordering and meaningful state. Existing native operations can be callable via Code Mode and other authorized projections; MCP is optional outward interoperability, not the internal routing authority.

### 10.2 Product proof: one continuous activity

A person opens a real agent thread and a running program graph. The corner minimap follows the correct active run; expanding it yields an interactive workspace rather than a separate conversation. The person selects a deterministic step or node, edits permitted state, or attaches a contextual question to the retained composer. Owner readback proves the actual effect or refusal. Switch to the same thread's source review, terminal and browser preview; select and annotate a visible browser element. Keep an existing durable artifact/reference and open it in a compatible native or embedded registered presentation. Open a second placement or a detached mirror; the underlying run and resource remain single. Navigate back to the original thread/graph, with draft, references, selection and execution history preserved.

Exercise the registered extension path: freeze host source, author and install one new compatible presentation/instrument for an existing real object or artifact using public supported contracts. It must observe and perform a permitted meaningful operation through the same owner, save and reopen its placement, and refuse unauthorized/stale effects. No central kind-switch edit, private fixture route or duplicated store to make the witness work. Disable/reinstall the extension, preserving its recoverable unknown descriptor. Built-in app behavior remains functional. This is not a requirement to implement all future CAD, simulation, Unity or native app engines in this release; prove at least one real non-graph artifact and one genuinely independently registered contribution. If the current registration seam cannot do so, implement the missing narrow adapter through the existing owner.

### 10.3 Theo participation

Keep one canonical agent identity across GPUI, Rune and applicable web surfaces. Show the existing programmable presence rather than introduce a new character runtime. A form (e.g., camera or boombox) can act as a real functional instrument with typed, scoped operations. Start an authorized activity and an overlapping one, observe proper arbitration and return, hot-revise a permitted authored form, and recover on invalid revision without losing the underlying activity. Close/reconnect the companion and preserve identity. Prove the user can choose quiet presence, decline suggestions, revoke control and stop a specific activity. A model change does not create another agent. Neither a new view nor an observation alone launches background work. Responsibilities are separately offered and accepted; retained references and receipts belong to the canonical owners.

**Exit:** the integrated activity, independently authored contribution, shared human/agent observation and action, real Theo runtime and continuity cases pass. Future domain expansions can follow the same contract without rewriting the shell. No claim of arbitrary external-application control or fully general world simulation is made.

## 11. Release policy and non-goals

Each release produces an immutable candidate manifest (source heads, dependency/engine pins, build profile, Theorem contract version, data migration, notices, artifact hashes), acceptance evidence and exact known limitations. Preserve applicable prior test suites, annotate genuine blockers, rehearse supported rollback using copied state, and separately record owner approval. No auto-merge, automatic deployment or production mutation follows from this proposed spec.

**Primary qualified platform:** macOS Apple Silicon, reflecting the inspected GPUI/Metal and Ladybird evidence. Linux parity is a separate qualification track; retain existing portable contracts, compile where supported, and report real compositor/backend coverage. No requirement to introduce Windows, iOS or browser-native clones under this desktop milestone. Theorem-UI integration includes the shared terminal implementation and its native adapter (D10, §7.4), plus compatible shared semantics and existing appearance/operation contracts; not a wholesale web redesign.

Explicit non-goals: new agent harness, T3 production backend, new OS, complete replacement of legacy browser, broad RustyRed rewrite, new GPU compositor, arbitrary extension compatibility, unbounded autonomy, universal browser compatibility, pixel-identical native/web rendering, or reimplementing every external app. Do not add a generic abstraction just to satisfy the wording of an acceptance case; prove useful existing consumers.

## 12. Decisions and limitations for review

The five milestone labels and goals are drawn from the requested roadmap. Revision 2 incorporates the owner’s explicit direction to reuse the Theorem-UI Rust terminal, and retains all original acceptance IDs. The shared-source extraction/package location, GPUI cell adapter, existing-host deployment arrangement and six additional verification cases are proposed engineering decisions; resolve and record them at S0. No native compilation or live terminal testing was performed for this amendment. The current local worktrees and host commit were not inspected; one guessed web host-adapter path was unavailable, so the precise TypeScript effect transport remains an S0 reconciliation task. The proposed candidate branch, scope prioritization, browser-enabled distribution default after qualification, macOS-first platform, dogfood minimum, independent-extension witness, and detailed verification sequence are author recommendations requiring owner approval. The historical reference pin is retained; a new current upstream pin, exact remaining parity inventory and real local integration heads are S0 deliverables. Existing PRs, test reports and source records were inspected, but no builds, tests, app launches, paid inference, local checkout edits, commits or deployments were performed during specification authoring. No official conformance verdict is expressed.
