<!--
PROVENANCE NOTICE:
Extracted source text supplied in the user handoff package (not a byte-exact reconstruction
of the original upload; line endings and rendered whitespace may differ).
Original upload filename: PLATINUM-MENTAL-MODEL-AMENDMENT-1.0.md
Original upload SHA-256: 3799a66331bad21636f794983bb43aaa9ebc30279ee91ef10911523d70a4f1b3
Preserved in repository on 2026-12-10 under docs/plans/graph-workbench-mental-model/sources/.
-->

# Platinum Graph Workbench — Mental Model Amendment 1.0

**Date:** December 9, 2026, America/Detroit.  
**Status:** Proposed design amendment and authored acceptance procedures. No native product was run, implementation was dispatched, baseline was accepted, or release was authorized.  
**Applies to:** the supplied GPUI Graph Workbench 1.0 specification and acceptance package. Preserve its 126 requirement IDs, 34 executable cases, 45 supplemental scenarios, 18 residual gates, and separate evidence authorities. This amendment adds a user-facing contract and operationalizes existing gates; it does not replace the package.

## Decision

Keep the specification's ownership architecture and extensibility. Before expanding the interface, require an ordinary user to complete a useful task from the normal entry point and correctly understand its consequential actions.

The native specification already distinguishes objects, placements, plans, runs, owners, and views. Its main risk is that implementing agents can expose too much of that internal model at once, while leaving the first useful route unspecified. A technically faithful implementation could still be difficult to understand.

Use the **Mental Modeling** workflow: define the intended user model; walk a real task; identify likely wrong predictions; repair the causes; verify behavior and understanding separately. The method is an original synthesis informed by the sources in §10, not a validated numerical measure of cognition.

## 1. Review findings and their limits

| Finding from the supplied sources | Implication | Amendment |
| --- | --- | --- |
| Product contract and GWB-DOM-005–006 already permit idle, manual, agent-free work. | A mandatory model, runtime, trigger, or active run would violate the intended experience. | Make the idle entry and complete creation path a first delivery witness. |
| GWB-FND-003, GWB-PGM-005–007 and the Shared conceptual model carefully separate identities and lifetimes. | The web interface's reported canvas/program collapse is not a finding about this native specification. | Translate these distinctions into a small vocabulary and visible action consequences. |
| Every one of the 34 executable cases resets a prepared fixture and mounts a full/minimap surface. AT-011 edits an existing plan; AT-017 runs an existing function; AT-026 connects existing ports. | These cases can prove behavior after setup. They cannot prove someone can enter, create the inputs and operation, or discover the route. | Add a cold-start native journey while retaining those cases. |
| GWB-GATE-011 and GWB-AT-DES-014 already require unfamiliar, uncoached users; GWB-PER-005 and GWB-DES-018 separate human acceptance. | Human usability was not omitted, but the gate is broad and appears late in delivery. | Specify predictions, recovery, transfer, and an early review within the first useful slice. |
| Delivery stages 1–2 build native/design infrastructure; stage 3 introduces active controls; stage 6 names unfamiliar-user review. The handoff also calls for an early control loop. | There is a sequencing risk, rather than a direct contradiction. | Build across the necessary layers for one complete task before broadening them. |
| Domain profiles cover machines, workflows, schemas, code, artifacts, and life tasks. | Library breadth can accidentally become default-screen breadth. | Give each task a purposeful view while retaining shared objects and optional cross-domain inspection. |

These are specification findings and design inferences. No native crash, import failure, typography defect, or confusing rendered screen was observed in this review.

The package's own validation report records 42 checker tests passed and all 34 product scenarios blocked without a native adapter. Those are historical checker results, not fresh native evidence from this review.

## 2. Compact user model

### The promise

**Arrange the things you are working with, connect or assign meaningful steps, see what is happening, and change the work without losing its context.**

The person needs a useful explanation of the task, not the complete engine ontology. For a first composition task:

| User concept | Meaning | Consequence |
| --- | --- | --- |
| Canvas | A saved place to arrange and inspect work. | Opening, rearranging, or closing it does not itself run or stop work. |
| Input | Material a step can use: numbers, a document, an image, or another result, as supported by its domain. | Its type and useful preview are visible. A document card is not automatically an image-processing input. |
| Step | A named operation or piece of work. | It says what it accepts, what it produces, what it needs, and whether it acts automatically or on request. Manual tasks remain manual. |
| Connection | A named relationship. | “Uses this result,” “must finish before,” “assigned to,” and “contains” have distinct meanings. Position alone creates none of them. |
| Result | The actual output of identified work and inputs. | It can be inspected and reused. Viewing it does not execute its producer. Old output remains identifiable after inputs change. |
| Run, when applicable | One execution of particular work. | Controls identify which execution they affect; draft edits and future defaults do not silently rewrite it. |

This vocabulary is scoped to this journey. A machine view can instead foreground **computers, assigned work, and connection state**; a schema view should use schema language. Do not impose dataflow terminology on every graph or a maximum concept count on the library.

For Platinum's organizational navigation, retain existing Space/canvas decisions: a saved canvas may belong to a Space, and may also be free. Do not make users create an executable program to obtain a canvas. The standalone library need not implement Spaces or prescribe a host's navigation.

### The action contract

Before a consequential action, the interface should make these answers obtainable: **what changes, which item, how much of it, when, how success will be recognized, and how to recover.**

| Ambiguous action | Proposed task-specific presentation | Preserved semantics |
| --- | --- | --- |
| Apply | “Apply to this run at its next checkpoint,” if supported | The selected run and owner-defined boundary are explicit. |
| Set machine | “Use this computer for future runs” | Existing admitted work keeps its binding. |
| Remove | “Remove from this canvas” | Removes the placement; deletion of the underlying object is separate. |
| Run | “Run calculation,” beside its inputs and execution target | The scope is the declared calculation and required dependencies, not arbitrary other work. |
| Resume / retry / start again | Show only supported choices with what is preserved or repeated | Distinct owner semantics remain distinct. |
| Success | “Request queued,” followed by acknowledged application and result | Sending an instruction is not proof that its desired outcome occurred. |

These labels are examples of semantic clarity, not a new mandatory global label registry.

## 3. First useful native slice

### Task A: create and revise a simple estimate

**Person:** someone familiar with basic desktop editing and the estimate they are calculating, unfamiliar with Theorem's implementation.  
**Start:** ordinary idle Platinum host; no active agent or model credential. An isolated owner fixture may provide real storage and deterministic execution, but it must not pre-create the canvas, input, operation, connections, or result.  
**Goal:** calculate a total, change an input, reuse the output, and return to the saved work.

| Stage | Visible cue and action | Required result |
| --- | --- | --- |
| Enter | A normal host entry opens the workbench; “New canvas” creates a saved work area. | An empty area with a useful next action; naming and organization do not obstruct work. |
| Add material | Add a supported numeric input and enter 120, 80, and 50 with a consistent currency unit. | The values and type are readable and editable; the saved input remains available independently of execution. |
| Choose work | Discover a registered total/sum operation through task language and add it. | The operation identifies the input it expects and the result it produces. No credential, graph trigger, or publication configuration is required. |
| Connect | Connect the input to the operation using pointer or keyboard controls. | The relationship is readable. An incompatible input is rejected with a local explanation and leaves the draft intact. |
| Run | “Run calculation” identifies the inputs and local deterministic target. | Pending is distinct from completed. The actual result is 250 in the input's unit, with its input basis retained. |
| Revise | Change 80 to 100. | The old 250 result is visibly from earlier inputs until rerun; the new acknowledged result is 270. A reactive policy could be supported separately, but must be advertised rather than inferred. |
| Reuse | Use the result in a supported next calculation, such as subtracting it from a 300 budget. | The next result is 30; this uses the actual output reference, not retyped or fixture-specific output. |
| Return | Close and reopen the canvas. | Inputs, composition and last results return. No calculation is redispatched merely to display them. |

The numbers are an independent oracle for a small fixture, not a complete application design. A supported list/total operation is an explicit first-party reference-host witness; the core library must remain extensible. Where this example requires a missing host capability, implement it at the correct owner boundary or visibly propose an equivalent useful deterministic witness. Do not silently replace it with a prebuilt graph.

This slice establishes composition and result comprehension. It does **not** satisfy the active-agent, machine/execution, media-generation, or full standalone-library requirements by itself.

### Task B: intervene in real running work

Retain GWB-DEM-001–003. In a real configured agent session, identify the active assignment from the compact overview, use a supported compact control, expand, steer one named current run, and inspect the actual changed result. Include a sibling run so wrong-target routing is detectable.

The bottom composer remains available. When used for steering, it names the recipient and whether delivery is immediate, queued at a supported boundary, or a response to an identified request. A retained draft does not silently retarget when selection changes. Pending delivery, accepted delivery, applied change, and the resulting artifact remain distinguishable.

Collapse/reopen preserves the work, recipient, draft, and pending request identity. Inspection and panning do not pause work. If a real provider/owner is unavailable, this task remains blocked; a simulated agent or successful deterministic calculation cannot satisfy it.

### Optional additional witness: images

The supplied native spec does not yet promise a generic file/image importer. A native “add image → connect operation → describe change → run → inspect and reuse image” path would be a valuable **new first-party host/domain witness**. It is not evidence of a pre-existing native defect or a universal core requirement.

If adopted, distinguish three capabilities: import and typed connection, deterministic image transformation, and instruction-driven image editing through a real eligible provider. Passing resize/grayscale does not establish the third. Preserve image media identity, original input, actual output bytes, input/output lineage, provider readiness, authorization, and recoverable failure. Do not require publication metadata before viewing the image.

## 4. Disclosure and layout decisions

| Moment | Visible information | Available on demand |
| --- | --- | --- |
| Empty canvas | Name/context, add material/task/step, ordinary navigation | Templates and advanced domain choices |
| Input selected | Recognizable preview, type, relevant edit and connection controls | Raw format, provenance, owner/revision details |
| Step selected | Purpose, essential inputs, useful settings, readiness, scoped action, output | Advanced model/runtime configuration and diagnostics |
| Running work | Selected work, target/recipient, real progress or truthful uncertainty, supported pause/steer | Detailed execution trace and resource topology |
| Blocked work | Specific missing requirement and a reachable remedy | Full diagnostic detail |
| Historical result | Result, its basis, historical marker, explicit reuse/fork/new-execution actions | Full lineage and receipts |

Keep the task's input, relevant step, and result easy to compare. Use compact/full continuity and semantic zoom already required in GWB-MAP and GWB-DES. Respect measured composer exclusion bounds. Do not solve every problem with a permanent inspector, another top toolbar, or a global permission panel.

Keep machine topology inspectable when the task requires it. A workflow can show its execution target as a concise fact without permanently mixing the complete machine graph into the working composition. This changes defaults, not the library's ability to compose domains.

Preserve expert efficiency through keyboard access, contextual actions, saved views, and reusable compositions invoking the same operations. Do not turn the graph into a forced wizard. Deferred controls need a discoverable route; “advanced” is not a substitute for designing that route.

## 5. Additive obligations and original mappings

The GWB-MM IDs identify this amendment only. They do not renumber, delete, or retroactively redefine the existing baseline. If the amendment is adopted, add explicit coverage links to the existing catalogue through its established authoring process.

| ID | Additional obligation | Existing requirements/gates operationalized |
| --- | --- | --- |
| GWB-MM-001 | Provide a task-scoped vocabulary and disclosure contract; keep necessary semantic distinctions visible while deferring irrelevant internals. | FND-009–011; CTL-002/003/011; DES-009/018; EXT-002 |
| GWB-MM-002 | Demonstrate the entire cold-start deterministic journey through normal native entry and controls. | Product contract; FND-009; PGM-001/002; CTL-011; DOM-005/006; GATE-006/011 |
| GWB-MM-003 | Expose relationship meaning and distinguish spatial placement, data use, scheduling dependency, and assignment where present. | FND-003/011; PGM-002/003; DOM-002; AT-026 |
| GWB-MM-004 | Make action target, scope, and timing predictable before a consequential command; preserve truthful pending/applied distinctions. | PGM-005/006; CTL-004–010; DOM-002; AT-006–015/018 |
| GWB-MM-005 | Explain blocking conditions near the affected action, retain partial work, and provide a supported recovery with a successful control. | FND-010; CTL-003/006/009; EDT-002; AT-007–010/026 |
| GWB-MM-006 | Make current/stale results, reuse, placement removal, closure, and reopening understandable without accidental execution or data loss. | FND-003; PGM-007; ART-001–005; MAP-003/006; AT-003/016/019 |
| GWB-MM-007 | Keep task-relevant defaults and expert routes coherent across compact/full and Plan/Operate/History contexts. | MAP-001–006; CTL-002/005; DES-014/017; EDT-008; GATE-002 |
| GWB-MM-008 | Assess prediction, discovery, result interpretation, recovery, and transfer early, then retain the final unfamiliar-user/developer gate. | PER-005; DES-018; DEM-001–005; GATE-011; AT-DES-014 |

All shorthand IDs in the last column have the existing `GWB-` prefix. The optional image witness is a separate scope proposal and is not silently included in these inherited mappings.

## 6. Acceptance procedures

**Current status of these procedures:** authored; native execution blocked because no candidate or adapter was supplied for this review. Human understanding remains unassessed.

| Case | Procedure and successful control | Observable oracle / failure caught |
| --- | --- | --- |
| GWB-MM-T01 — Cold start | Perform Task A from the idle host through visible controls. Enter values, discover operation, connect, execute, revise, reuse, reopen. | Native interaction trace plus independent owner/result readback: 250 → 270 → 30, retained composition, no reopen dispatch. Catches prepared-fixture-only success and a nonfunctional creation path. Maps MM-001/002/003/006. |
| GWB-MM-T02 — Block and recover | Attempt an incompatible connection; correct it. Separately remove a required dependency of an advertised operation and restore it through an available path. | The reason/remedy is present at the affected action; inputs and edits survive; valid completion succeeds. Catches an inert disabled button, crashing run path, and deny-all implementations. Maps MM-003/005. |
| GWB-MM-T03 — Steer the intended work | With two real current runs, send a supported change to one; observe delayed acceptance, then application and the actual result. Include an owner rejection and recovery. | Recipient, timing, draft, correlation and owner effects agree; sibling is unchanged. Delivery is not presented as achieved outcome. Maps MM-004/005/007; extends original AT-006–012. |
| GWB-MM-T04 — Machine consequences | Move a computer card, select a different future execution default, then admit new eligible work. Inspect existing work. | Layout-only move leaves defaults/bindings unchanged; new admission uses accepted default; current run keeps its binding. Migration, if supported, is separately invoked. Maps MM-003/004. |
| GWB-MM-T05 — Identity and lifetime | Place a result on another canvas; remove one placement; close/reopen views. Perform explicit stop/freeze only where supported. | Canonical identity survives placement removal; no duplicate run or automatic freeze; advertised owner lifetime and saved result hold. Maps MM-006. |
| GWB-MM-T06 — Context and access | Change compact/full, inspect history, edit with keyboard, return to live work with an unsent draft. Resize with composer growth. | No wrong-target dispatch, lost draft, execution duplication, inaccessible action, focus theft, or composer occlusion. Context and recipient stay legible. Maps MM-004/007. |
| GWB-MM-T07 — Human predictions and transfer | Run the participant procedure below on Tasks A and B and the consequential actions in T04–T06. | Record actual predictions, route discovery, interpretations, assistance, and transfer. A severe wrong-scope belief remains a blocker even if scripted behavior passes. Maps MM-001–008; extends GATE-011 and AT-DES-014. |
| GWB-MM-T08 — Unfamiliar extension | Retain the independent developer test. Add a consumer-owned kind with a clear purpose, typed inputs/outputs, readiness, result, and truthful unsupported states. Give a related task to an unfamiliar intended user. | Public contracts suffice without core edits; learned meanings transfer while domain differences remain understandable. Preserve all original independent-consumer gates. Maps MM-001/003/008; EXT-010, PKG-003, DEM-005. |

### Participant procedure

Use a real build and document the participant's relevant experience. Ordinary onboarding may introduce the product; it must not rehearse the exact test route. Do not give the participant implementation descriptions, hidden IDs, or expected answers.

For consequential actions, ask neutral prediction questions before acting. Record the words used and the visible cues supporting the prediction. Then observe action selection, actual effect, interpretation, and recovery. To assess natural task completion or time, use a separate pass without prediction interruptions; the questions themselves can change behavior.

Essential probes:

1. What changes if you move this computer card?
2. What changes if you select this computer for future work?
3. Does this edit affect the plan draft, the current execution, or later work?
4. What continues after closing this view?
5. Does placing this item on another canvas make another object?
6. Does opening the saved result execute its producer?
7. What does this particular connection mean?
8. Has the instruction been sent, accepted, applied, or reflected in a result?

After one useful task, change the material and relevant starting state. Ask for an adjacent outcome without reteaching the route. Test a meaningful structural/domain variation later as required by DEM-005, rather than only renamed fixture values.

Do not average predictions into a universal cognitive score. Record each misunderstanding and its consequence. A belief that would act on the wrong target, repeat an effect, lose work, or mistake pending for success requires repair and reevaluation. Keep human usefulness/desirability judgment with the authorized reviewer. The original minimum unfamiliar-user and developer requirements remain minimum qualitative gates, not statistical population claims.

### What automation can establish

Keep original native input and owner-oracle checks. Add first-use setup/actions to the existing adapter only after inspecting the real host APIs. Do not invent callable native operations in this document or replace a missing driver with a simulator. Existing semantic selectors can test behavior but cannot prove a human finds those controls.

The optional Mental Modeling contract checker validates declared concepts, actions, transitions, prediction coverage, and evidence-status consistency. It never executes Platinum or verifies human understanding. Its checker tests must stay separate from GWB-MM-T01–T08 and from official assessment evidence.

## 7. Delivery amendment

Keep the original stages and their outstanding obligations, but organize the first slice across them:

1. **During stage 0:** attach the compact model, normal-entry story, visible cues, and difficult predictions to the existing spec. Walk through sketches or a prototype. An agent walkthrough identifies hypotheses; it does not pass the human gate.
2. **Across stages 1–3:** implement the minimum real native/owner path for Task A, then Task B's essential control loop. Build design and layout capability needed for those paths. Preserve broader resolver, extension and domain obligations as remaining scope.
3. **Before broadening the default interface:** observe an unfamiliar intended user on the working slice; repair wrong models, blocked actions, and lost work. This is evidence gathering within existing authorization, not an extra universal approval ceremony.
4. **Continue stages 4–6:** prove domain breadth, durable collaboration/export, developer adoption, accessibility, performance, and full human acceptance. An early narrow slice does not count as full GWB-1.0 acceptance.

An implementation agent's completion report must include the complete ordinary path, observed owner/result evidence, pending/blocked tests, and actual human-review status. A green build and polished screenshots are supporting evidence, not completion of these obligations.

## 8. Small repository hook

Proposed addition to relevant AGENTS.md files; no repository instructions were edited in this review:

> Before building or substantially changing a user-facing workflow, use Mental Modeling. Record the intended user/outcome, necessary concepts, actions with target/scope/timing, visible states, first complete journey, recovery, and predictions. Walk from the normal entry using visible or discoverable cues. Preserve meaningful domain distinctions and authority; defer irrelevant decisions. Complete a useful path before broadening the interface. Verify real behavior and human understanding through the existing acceptance process. Prepared fixtures, screenshots, structural checks, and agent self-review do not establish unfamiliar-user usability. Retain stable criteria and report missing evidence. Scale this work to the change; add no parallel tracking system or blanket approval requirement.

## 9. Evidence and provenance

Source inspection independently confirmed the 34-case prepared-fixture pattern. This review did not rerun the source package's historical 42 checker tests or any native scenario. The original archive and its criteria remain unchanged.

| Source within supplied package | SHA-256 |
| --- | --- |
| SPEC-GPUI-GRAPH-WORKBENCH-1.0.md | `5085640e4cb9fe9737b5837acb468444ebcc071cb2c5e102f2c2c335a5637920` |
| ACCEPTANCE-GPUI-GRAPH-WORKBENCH-1.0.md | `d8eacd7ef08e52344f2d0f0e3dedb721966d71fd214fec8ec97fe56a03fe2b49` |
| acceptance/cases.json | `777544be141b17cb46db956781c73f7bb924ad56e9b23ad750d1372ecccd6861` |
| VALIDATION-REPORT.md | `e441f2926cd6993c1a9ec759a09b1c985b81e80b5004521b438822df1cf3a122` |

The companion JSON contract is a portable authoring representation, not a native Theorem schema. It describes the bounded Task A witness, not every legal interaction or an implementation state machine; other creation orders remain available. Its target is this specification; behavioral checks are blocked and human checks unassessed. A structurally valid JSON contract does not establish correctness of the proposed UI.

## 10. Research sources and attribution

- [Green and Petre (1996), Usability Analysis of Visual Programming Environments: a Cognitive Dimensions Framework](https://web.engr.oregonstate.edu/~burnett/CS589and584/CS589-papers/CogDimsPaper.pdf), Journal of Visual Languages & Computing 7(2), 131–174. The paper supplies a task-sensitive vocabulary for structural tradeoffs, illustrated with LabVIEW and Prograph. It explicitly distinguishes the framework from a cognitive model of the user. Its list has 13 dimensions; it supplies no universal simplicity score.
- [Green and Blackwell (1998), Cognitive Dimensions of Information Artefacts: a tutorial](https://www.cl.cam.ac.uk/~afb21/CognitiveDimensions/CDtutorial.pdf). Useful for reasoning about notation, environment, activity, and the costs of design changes rather than applying every dimension as a rule to maximize.
- [Wharton, Rieman, Lewis and Polson, TR 93-07, precursor to the 1994 cognitive walkthrough chapter](https://www.colorado.edu/ics/sites/default/files/attached-files/93-07.pdf), printed pp.3 and 9. The walkthrough questions concern subgoals, discovery, action/effect association, and feedback. They support credible interaction reasoning, not automatic certification.
- [Norman (1997), How Might People Interact with Agents](https://jnd.org/how-might-people-interact-with-agents/). A historical argument for understandable agent actions, accurate expectations, feedback and control. The original date appears in the page's publication footnote; the page itself was posted later.

The action contract, proposed labels, task selection, amendment IDs, test procedures, and checker are design recommendations created for this work. They are not findings claimed by those sources.
