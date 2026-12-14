# Platinum Unified Workspace 1.0 — revision 2 technical requirements

**Status:** Proposed, unimplemented/unassessed by this handoff. Normative only on approval.

Companion to [the product specification](SPEC-PLATINUM-UNIFIED-WORKSPACE-1.0.md). Each requirement has one authored ID and a corresponding initial acceptance case in [the plan](PLAN-AND-ACCEPTANCE.md). Existing parent IDs remain intact. The owner column identifies the seam to reconcile, not a mandate to create a new crate. MUST applies to the stated milestone; if an existing owner cannot support the obligation, report the gap rather than weakening the contract.

## Platinum 1.1

| ID / obligation | Responsible boundary | Required behavior | Verification |
| --- | --- | --- | --- |
| PUW-001 — Integration and branch preservation | Platinum integration owner | Reconcile actual local/remote source ancestry, dirty work, prior acceptance cases and source provenance before integrating; preserve unrelated work and all required behaviors. Never reset, duplicate or silently omit a lane. | PUW-AT-01 |
| PUW-002 — Single workbench and shared layout | WorkbenchView, DesktopController, PanelLayoutStore | One active workspace shell and placement authority must mount Code/Agent, graph, browser, settings and Design Lab without duplicating thread/draft, agent/run, PTY or browser page owners. | PUW-AT-02 |
| PUW-003 — Unified renderer dependency | GPUI vendor and native renderer | Keep one compatible GPUI Kit/GPUI family and reconcile the custom-pass/backdrop and shared-frame patch sets, including shader ABI copies. Preserve bounded allocation, format validation, order, crop, clipping and completion-bound release. | PUW-AT-03 |
| PUW-004 — Build profiles and packaged launch | Cargo, packaging and host adapter | Default Layer 1 build must remain browser-free; explicitly qualified browser-enabled distributable must launch its actual engine and expose integrated surfaces. Missing runtime/version mismatch must degrade honestly; keep existing data. | PUW-AT-04 |
| PUW-005 — Migration and rollback | Settings, layouts and local profile owners | Version migrations must be idempotent and lossless for supported prior state and preserve unknown descriptors; failed migration must keep recoverable previous state. Document rollback limitations. | PUW-AT-05 |
| PUW-006 — Candidate gate and evidence | Release/verification owner | Record exact source, engine, dependencies, feature flags, backend compatibility, artifact hashes and oracle classes; preserve prior criterion IDs and do not promote fixture or historical evidence to integrated conformance. | PUW-AT-06 |

## Platinum 1.2

| ID / obligation | Responsible boundary | Required behavior | Verification |
| --- | --- | --- | --- |
| PUW-007 — Reference inventory and comparison | Parity inventory and verification owner | Maintain original T3 pin and separately pin current upstream at S0, classify all in-scope workflows and compare independent clients. Source dispositions must not be used as acceptance statuses. | PUW-AT-07 |
| PUW-008 — Project and thread organization | ThreadCatalog, StreamProjector, Theorem thread owner | Project/environment grouping, multiple roots, search, ordering, pins, archive/restore/delete and status must resolve canonical identities. Partial or failed snapshots never imply deletion. | PUW-AT-08 |
| PUW-009 — Composer and captured intent | DraftStore, editor, Theorem chat submission | Preserve bottom composer, IME, selection, attachments, typed range refs, account/model/effort and captured recipient. Voice result lands only in originating draft; explicit send only; uncertain delivery deduplicated. | PUW-AT-09 |
| PUW-010 — Timeline and active control | StreamProjector, run owner | Render ordered actual text, tools, plans, questions, approvals, rich objects, subagent and error parts; retain unknown parts. Resume stream by cursor and route stop/approval to exact run and request. | PUW-AT-10 |
| PUW-011 — Settings and appearance workflows | SettingsStore, AppearanceStore, provider/environment owners | Coherent normal settings routes, search, scope, inheritance, reset, preview and failed-write recovery; no duplicate settings surface or silent scope fallback. Preserve existing composer/terminal/Notes semantics. | PUW-AT-11 |
| PUW-012 — Onboarding and provider accounts | Existing setup, secret and provider owners | Resumable setup must distinguish Theorem account, environment access and provider account. Only supported sign-in, model, effort and continuation routes are offered; no ambient credential fallback. | PUW-AT-12 |
| PUW-013 — Environment routing and reconnect | ConnectionSupervisor, resource and host owners | Resolve every operation to intended local/remote environment; preserve ordered cursor and deduplication; distinguish offline, revoked, stale and unavailable; no implicit sibling fallback. | PUW-AT-13 |
| PUW-014 — Editable code and reveal | Existing file/document/workbench owners | Reveal exact checkout, file and range from chat, terminal, tree and diff, then edit/save using the actual owner. Historical content remains read-only; preserve dirty buffers and revision conflict recovery. | PUW-AT-14 |
| PUW-015 — Run-scoped review and feedback | GitReviewView, ScmService, Theorem run receipts | Distinguish branch, staged/unstaged, working-tree and exact agent run changes; attach typed revision/range feedback without sending. Never label all uncommitted files as agent changes. | PUW-AT-15 |
| PUW-016 — SCM and worktrees | ScmService and actual Git host | Support safe stage/unstage, branch/worktree selection, commit and discard through current guarded owner state. Scope and repository identity mandatory, stale destructive mutation refused. | PUW-AT-16 |
| PUW-017 — Forge PR and CI workflows | Existing provider-aware SCM/forge adapters | Expose supported PR status, diffs, review drafts/comments and checks, retaining target revision/account. Publish only explicitly authorized operations. Unsupported provider actions remain visible refusals. | PUW-AT-17 |
| PUW-018 — Terminal and process lifetime | Shared terminal client and canonical Theorem IDE host owner | Pane hide/move/theme switch must not terminate a process. Lifetime follows actual owner, not view or app; legacy in-process sessions end with their owner. Advertised surviving or durable sessions must reattach to the same actual host/core binding. | PUW-AT-18 |
| PUW-019 — Panels, navigation and utilities | Registered placements, dock and command palette | Use real split/resize/tab/overflow/reveal actions and common commands; preserve resource lifetime, unknown descriptors, focus and draft. Expose truthful utility and capability states. | PUW-AT-19 |
| PUW-020 — Agent coordination | Existing Theorem run/delegation and thread owners | Expose actual subagent/side-thread/delegated work identity, status, steering, stop and continuation where supported; no second execution scheduler or simulated statuses. | PUW-AT-20 |
| PUW-021 — Daily-use product gate | Release owner and human reviewer | Engineering release requires actual end-to-end work and independent reference outcomes, not fixture totals. Freeze dogfood scope and performance budget before grading. | PUW-AT-21 |

### 1.2 terminal convergence amendment (D10, §7.4)

Existing IDs retained; new IDs append to the inventory, not a renumbering of other milestones. All six are required for 1.2.

| ID / obligation | Responsible boundary | Required behavior | Verification |
| --- | --- | --- | --- |
| PUW-043 — Shared source and dependency closure | Theorem-UI terminal crates, native host adapter, Cargo owners | Both clients must consume one pinned implementation of VT/input and process-pane semantics, preserving native/wasm builds and upstream tests; use existing portable core, extract only missing boundary; no copied divergent engine or embedded browser terminal. | PUW-AT-043 |
| PUW-044 — Terminal rendering and input parity | Shared workbench-vt, workbench-process and GPUI adapter | Preserve source-supported screen, input and view behavior including ANSI/256/RGB, wide graphemes, alternate screen, cursor modes, query replies, selection/copy, search, scrollback, mouse/focus, IME, bracketed paste and resize. Shared encoders own bytes; native adapter owns physical delivery. | PUW-AT-044 |
| PUW-045 — Canonical host and cross-client continuity | Theorem IDE host TerminalRegistry, native/Herdr backends, environment and connection owners | Open/attach/adopt/replay/resize/end must use the actual host, binding and generation; native and web attach to same authorized process, not spawn copies. Lifetime follows actual owner; no silent remote/local fallback or fabricated durability. | PUW-AT-045 |
| PUW-046 — Process pane and shared input authority | Shared ProcessPanel, host terminal claims, human/agent control | Reuse actual choose/open/attach/detach and agent claim/release/hand-back behavior. Owner fences effects by scope, attachment, epoch/generation and input ID; only authorized control writes or resizes; no inference from passive output. | PUW-AT-046 |
| PUW-047 — Agent terminal and appearance integration | Portable agent-terminal/command view logic, existing chat owner, AppearanceStore and Design IR | Reuse applicable shared agent-terminal transcript/command drawing and interaction logic with actual canonical thread/action routing, not another agent runtime. Preserve shared terminal palette and override semantics, native role presentation, selection/focus and unobscured main composer. | PUW-AT-047 |
| PUW-048 — Migration and retirement | Platinum terminal view/controller and legacy registry, profile owners, release reviewer | Migrate descriptors/preferences without loss; do not silently kill or respawn legacy live PTYs; retire duplicate production terminal code after compatibility proof; preserve required former PTD behavior and browser-free packaging. | PUW-AT-048 |

## Platinum 1.3

| ID / obligation | Responsible boundary | Required behavior | Verification |
| --- | --- | --- | --- |
| PUW-022 — Browser workspace lifecycle | PresenceBrowserView and browser owner | Expose normal navigation, history controls, tab/page placement, resize/detach/restore and honest load/error/crash state with stable page and partition identities. | PUW-AT-22 |
| PUW-023 — Scoped local and remote previews | Environment/resource preview owner | Resolve preview endpoint through explicitly selected authorized environment; remote loopback never resolves to desktop loopback. No ambient network discovery or secret exposure. | PUW-AT-23 |
| PUW-024 — Direct frame lifecycle | Ladybird hub, IOSurface bridge, GPUI | For qualified macOS path preserve current direct surface, explicit crop/orientation/alpha, scale and GPU completion leases. Fallback is metered and truthful; hidden view bounded. | PUW-AT-24 |
| PUW-025 — Semantic selection and Xanadu | Browser observation adapter and existing selection/annotation owner | Selection must carry actual page/session/navigation revision, semantic target, available bounds/style/source evidence and scope. Keep observed versus inferred associations distinct. | PUW-AT-25 |
| PUW-026 — Observation subscriptions | Existing event/operation owners | Expose scoped relevant browser state changes with snapshot/cursor and bounded subscriptions; observe-only grant cannot perform actions or start inference; gaps resync. | PUW-AT-26 |
| PUW-027 — Human/agent control and effects | Browser action owner and permission/control gate | All actions bind target and current generation, expected observation and effective authorization. Human takeover revokes queued control at dispatch; trusted-user-only actions refuse; uncertain effect not blindly retried. | PUW-AT-27 |
| PUW-028 — Browser isolation and compatibility | Browser profile, origin and engine owner | Origin/profile separation and data-minimized scoped capture must hold; define tested engine/site workflows and unsupported actions. No credentials in general observations or logs; no privileged host bridge exposed to arbitrary page. | PUW-AT-28 |
| PUW-029 — Collaborative preview witness | Code, browser, agent and document owners | Human and agent must work on the same live preview and real source changes with selection, annotation, feedback and retained thread. Preserve authorized page identity where possible. | PUW-AT-29 |

## Platinum 1.4

| ID / obligation | Responsible boundary | Required behavior | Verification |
| --- | --- | --- | --- |
| PUW-030 — Role inventory and adoption | AppearanceStore, Design IR and actual component owners | All major native roles must consume appropriate existing recipes with declared material, geometry, elevation, focus and fallback applicability. Palette-only or specimen-only adoption insufficient. | PUW-AT-30 |
| PUW-031 — Stable composer and spatial hierarchy | Workbench, composer, sidebar and overlay owners | One recognizable bottom composer, usable context controls beneath writing region, quiet continuous ground and contextual chrome. Terminal/minimap/popup/immersive surface cannot cover required composer or focused control. | PUW-AT-31 |
| PUW-032 — Materials and rendering safety | RoleSurface, Design Lab and GPUI renderer | Rich glass/shape/elevation where appropriate with explicit safe fallback, contrast and clipping; external imported frame backdrop exclusion remains enforced. Respect Reduce Transparency/Motion. | PUW-AT-32 |
| PUW-033 — Visual and accessibility acceptance | Design Lab, component owners and independent human reviewer | Verify whole mounted compositions in declared environments and states; real keyboard/screen-reader roles, selection and focus; readable contrast, density and reflow. No score can replace mandatory behavior. | PUW-AT-33 |
| PUW-034 — Live preview/activation continuity | AppearanceStore and all mounted resource owners | Preview/cancel/activate/restore must preserve actual draft, editor, run, PTY, page, frame lease, graph and view state. Persist approved effective design only. | PUW-AT-34 |
| PUW-035 — Design self-customization | Existing Design Lab/Pattern Language owners | User can author/infer valid role recipe, see ambiguity, preview/restore and export supported projection; publishing and activation remain distinct and permission-fenced. | PUW-AT-35 |
| PUW-036 — Performance and renderer regressions | Native renderer, hosts and verification owner | Freeze comparable baseline workload and accepted budget for cold start, input, frame pacing, memory and streaming; verify ordinary and feature build. Onscreen timing cannot be replaced by offscreen evidence. | PUW-AT-36 |

## Platinum 1.5

| ID / obligation | Responsible boundary | Required behavior | Verification |
| --- | --- | --- | --- |
| PUW-037 — Shared identity and operation projection | Existing Theorem/native operation and resource owners | Expose compatible typed observation, selection, operation and result through actual owners; resource and placement identities separate; no new universal bus/store or mandatory MCP-only routing. | PUW-AT-37 |
| PUW-038 — Event flow and bounded context | Existing operation/event adapters and agent context | Support snapshot/cursor, filtered relevant changes, cancellation, gap recovery and bounded rate/queue. No whole-world prompt dump or automatic inference from observation. | PUW-AT-38 |
| PUW-039 — Graph minimap and live steering | Graph Workbench, active run and composer owners | Minimap follows correct live run; expanding graph preserves thread and draft; selected target can attach question or invoke permitted steering with verified effect. Deterministic calculation and real Theorem run stay distinct. | PUW-AT-39 |
| PUW-040 — Durable artifact and independent contribution | Existing artifact/document/resource owners and presentation registry | Mount a real non-graph artifact and independently register one new useful view/instrument through public contracts with read/action and persistent placement, no host source edits after freeze. | PUW-AT-40 |
| PUW-041 — Programmable Theo continuity | Existing Theo/PsychoScript/Rune runtime and canonical agent owner | Preserve one agent identity, runtime revision fences, functional instruments, overlapping activity arbitration, safe hot revision/rollback, quiet presence, explicit responsibility and revocable control. | PUW-AT-41 |
| PUW-042 — Integrated continuity and final release | All real owners and release reviewer | Prove one continuous human/agent activity across graph, Code, terminal, browser, real artifact and Theo with retained references and independent views; release evidence and owner sign-off bound to candidate. | PUW-AT-42 |

## Cross-cutting controls

All operations must retain correct identity, ownership, permission, revision, lifecycle and actual error state. Changes must preserve scoped existing data and declared unknown-field compatibility. Review all new effects, persistent mutations and provider transfers at their actual owner boundary; a UI preflight alone is not an atomic guard. Preserve existing license notices, dependency pins and documentation. New cross-platform support must be qualified separately. Performance limits are accepted at S0; no invented numbers become retroactive passing evidence.
