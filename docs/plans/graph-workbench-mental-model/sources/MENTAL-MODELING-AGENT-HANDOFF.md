<!--
PROVENANCE NOTICE:
Extracted source text supplied in the user handoff package (not a byte-exact reconstruction
of the original upload; line endings and rendered whitespace may differ).
Original upload filename: MENTAL-MODELING-AGENT-HANDOFF.md
Original upload SHA-256: b7710a2fd1b4864a85ace1e79bd39a85e4af4f9a8f1e7151c5038717d9768944
Preserved in repository on 2026-12-10 under docs/plans/graph-workbench-mental-model/sources/.
-->

# Start here — Mental Modeling for Platinum

## Goal

Make Platinum's Graph Workbench understandable during real use. Preserve the GPUI Graph Workbench 1.0 architecture and full scope. Add a compact user model and verify one useful path before broadening the interface.

This is a specification handoff. It does not itself authorize product implementation, external agent dispatch, baseline acceptance, or release. Follow the user's current authorization.

## Read in this order

1. The compact model and first useful slice in `PLATINUM-MENTAL-MODEL-AMENDMENT-1.0.md`, §§2–4.
2. Its additive requirement mappings and acceptance procedures, §§5–7.
3. The original GWB-1.0 product contract, applicable owner/identity contracts, and implementation handoff.
4. Use `mental-modeling` when available. Its core workflow is reproduced below so this handoff is usable in a different agent environment.

## Core workflow

1. **Describe the task.** Name the person, prior knowledge, ordinary starting point, useful outcome, and a realistic failure.
2. **Define the model.** List necessary user concepts and relationships. For important actions specify verb, target, scope, timing, feedback, and recovery. Keep owner internals separate from user vocabulary without erasing meaningful differences.
3. **Walk the route.** At each step identify the visible cue, how the person discovers the action, what they expect, and how they interpret the result. A prewired graph is not a first-use journey.
4. **Repair concrete confusion.** Remove duplication, improve naming, defer irrelevant decisions with a discoverable route, and reveal dependencies/consequences when needed. Avoid arbitrary control-count limits, forced wizards, or hiding authority and effect semantics.
5. **Verify three claims separately.** Contract completeness, real native/owner behavior, and unfamiliar-user understanding require different evidence. Agent review and checker tests do not establish human usability.

## First work to deliver in an authorized implementation

Start from idle Platinum: create a saved canvas, add numeric inputs, discover a registered total operation, connect it, run through the real owner, inspect the result, change an input, reuse the output, and reopen without redispatch. The amendment gives exact fixture values and failure controls. Preserve keyboard access and the bottom composer.

Next retain the required real active-agent loop: compact control → expand → steer a named current run → distinguish delivery/application → inspect the actual result → collapse/reopen with the draft and target preserved. Deterministic output cannot substitute for agent behavior.

The optional image journey is a new host/domain witness, not an assumed existing native importer or a new requirement for every core-library consumer.

## Boundaries

- Retain original GWB IDs, cases, residual gates, native owners, and official evidence authorities. The amendment's GWB-MM IDs are additive proposals.
- A canvas is a saved composition; objects and executions retain their existing owners. Placement is not duplication, view closure is not cancellation, and plan edits are not silent current-run changes.
- The standalone library remains independent of Theorem; task-specific presentation does not narrow its extension capability.
- Preserve Plan/Operate/History semantics with visible context and scoped actions, without permanent competing toolbars.
- Do not invent native APIs, direct-set product state to pass a scenario, or convert absent integration into success.

## Evidence to return

Show the ordinary entry-to-result path, successful control, recovery, owner readback, retained/reopened work, and exact candidate/environment. Report GWB-MM-T01–T08 as executed, blocked, or unassessed as appropriate. Include early user predictions and observed misunderstandings when available. Retain the final unfamiliar-user and developer gates.

The companion JSON is optional authoring input for a structural checker. A passing check only means its declared references and evidence states are coherent. It is not product acceptance.
