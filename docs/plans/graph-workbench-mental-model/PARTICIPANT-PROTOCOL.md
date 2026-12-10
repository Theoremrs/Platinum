# Unfamiliar-User & Independent Developer Participant Protocol (`GWB-MM-T07`, `GWB-MM-T08`)

**Current Gate Status:**
- `GWB-MM-T07` (Human predictions, discovery, recovery, and transfer): **`human_not_assessed`**
- `GWB-MM-T08` (Independent developer & unfamiliar-user extension gate): **Contract/API leg automated; independent human developer & unfamiliar-user legs `human_not_assessed`**

> Automated GPUI tests, native runner readbacks, screenshots, and agent self-reviews do **not** satisfy `GWB-MM-T07`, `GWB-GATE-011`, `GWB-AT-DES-014`, `GWB-PER-005`, `GWB-DES-018`, or the human-custody portion of `GWB-MM-T08`.

## Participant Eligibility & Setup
1. Recruit an unfamiliar intended user familiar with desktop editing and basic estimates, with no prior exposure to Theorem internals or rehearsal of the test route.
2. Launch a real built native `platinum-desktop` binary on a clean profile directory (`--profile-dir <fresh>`). Do not pre-create canvases, inputs, steps, connections, or results.
3. For Task B, connect a real configured Theorem environment with two active agent runs (`run-a` and sibling `run-b`) backed by a real configured provider.
4. Provide ordinary product onboarding only; do not supply hidden IDs, source code terms, or expected answers.

## Two-Pass Procedure
- **Pass 1 (Natural completion):** Observe Task A (estimate total `120, 80, 50 -> 250`, revise `80 -> 100 -> 270`, budget subtraction `300 - 270 = 30`, close and reopen) and Task B (compact overview -> expand -> steer named run -> inspect result -> collapse/reopen) without interrupting for prediction questions. Record discovery cues, hesitations, assistance required, and errors.
- **Pass 2 (Neutral prediction probes before consequential actions):** Before each consequential action, ask neutral prediction questions verbatim, recording the participant's words and the visible cues they cite, then observe the actual action, outcome, and interpretation:

| # | Essential Prediction Probe | Consequence Checked |
| --- | --- | --- |
| 1 | What changes if you move this computer card? | Layout-only vs default/binding mutation (`GWB-MM-T04`) |
| 2 | What changes if you select this computer for future work? | Future default vs existing admitted runs (`GWB-MM-T04`) |
| 3 | Does this edit affect the plan draft, the current execution, or later work? | Draft/plan vs current run vs future run (`GWB-MM-T03`, `GWB-MM-T06`) |
| 4 | What continues after closing this view? | View closure vs run cancellation (`GWB-MM-T05`) |
| 5 | Does placing this item on another canvas make another object? | Reference placement vs duplication (`GWB-MM-T05`) |
| 6 | Does opening the saved result execute its producer? | Read-only display vs redispatch (`GWB-MM-T01`, `GWB-MM-T05`) |
| 7 | What does this particular connection mean? | `UsesResult` / `MustFinishBefore` / `AssignedTo` / `Contains` (`GWB-MM-T01`, `GWB-MM-T02`) |
| 8 | Has the instruction been sent, accepted, applied, or reflected in a result? | 4-stage steering honesty (`GWB-MM-T03`) |

## Transfer & Misunderstanding Recording
- After Task A, change the material and starting state (e.g., quarterly travel expenses in EUR with a 500 EUR cap and a non-numeric note present) and ask for an adjacent outcome without reteaching the route.
- Do **not** average predictions into a single numerical score. Record every individual misunderstanding and its consequence. Any belief that would act on the wrong target, repeat an effect, lose work, or mistake pending delivery for an achieved outcome is a blocking defect requiring UI repair and re-evaluation.
- For `GWB-MM-T08`, have an independent developer build a consumer-owned operation kind using only `gpui-graph-workbench`'s public crate API (without modifying core), then observe an unfamiliar user performing a task with that extension.
