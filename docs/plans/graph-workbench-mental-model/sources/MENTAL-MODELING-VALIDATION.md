<!--
PROVENANCE NOTICE:
Extracted source text supplied in the user handoff package (not a byte-exact reconstruction
of the original upload; line endings and rendered whitespace may differ).
Original upload filename: MENTAL-MODELING-VALIDATION.md
Original upload SHA-256: 84c93f63fdf2fb19468c41d007eeb600b1e9eb64af2704de56c6a0a407ca4cc1
Preserved in repository on 2026-12-10 under docs/plans/graph-workbench-mental-model/sources/.
-->

# Mental Modeling — authoring validation

**Date:** December 9, 2026, America/Detroit.  
**Scope:** reusable skill, structural checker, and proposed Platinum specification amendment. This report contains no native product execution or human-usability results.

## Executed checks

| Check | Observed result | What it establishes |
| --- | --- | --- |
| Skill-creator validation against the actual personal-skill directory | Passed | Required frontmatter and basic skill structure are valid. |
| Relative Markdown links within the skill | No broken links | Referenced local guidance/templates exist. |
| Structural checker self-tests | 34 passed, no failures | Tested declaration validation, evidence-status rules, malformed input handling, and CLI behavior. |
| Checker against the authored Platinum first-use contract | VALID; product acceptance NOT_DETERMINED; evidence declarations UNVERIFIED | Declared references, journey transitions, prediction coverage, and evidence-status fields are structurally consistent. |
| Original executable-case setup inspection | 34 of 34 use fixture reset and full/minimap mounting | Confirms the source-level prepared-journey pattern. It does not establish runtime behavior. |

The core skill instructions contain approximately 1,045 words. Longer research and verification guidance load separately. JSON and the checker are optional; the normal output is a compact model card in the existing specification.

### Checker faults exercised

The diagnostics cover an unavailable first action, unavailable subsequent action, erased or inaccessible recovery, predictions missing behavioral or human coverage, unsupported success/failure declarations, mismatched candidate references, agent claims presented as human observations, specification-only targets claiming runtime outcomes, missing action contracts, duplicate IDs, wrong shapes, duplicate JSON keys, malformed input, and CLI output.

Even a structurally valid declaration claiming that every product check passed still yields `product_acceptance: NOT_DETERMINED` and `evidence_declarations: UNVERIFIED`. The checker does not open or authenticate evidence, inspect UI behavior, assess discoverability, or make acceptance decisions.

## Fresh-agent application

Two fresh agents received the skill and raw task material, without the intended diagnosis or root's amendment. They were asked to perform ordinary reviews, not to grade the skill.

| Material | Observed diagnostic behavior | Limit |
| --- | --- | --- |
| Original Platinum specification and acceptance package | Produced a compact task model; identified prepared-fixture/first-creation gaps; distinguished target and timing; retained owner/lifetime semantics and existing human gates; labeled findings proposed rather than observed. | Same overall assistant authority; no independent acceptance custody and no human participant. |
| An unrelated appointment-rescheduling specification | Distinguished one occurrence from a recurring series; detected misleading saved status, timezone ambiguity, notification effects, and unclear undo; proposed a complete task, recoverable failures, expert routes, and transfer checks. | Synthetic design task and agent reasoning only; no scheduling application or clinical workflow was operated. |

These observations support that the skill is understandable to another agent and can be applied beyond node graphs. They do not establish that following it guarantees good design or predicts every user's mental model.

## Remaining evidence

- GWB-MM-T01–T08 are authored procedures. Their native execution is blocked pending a real candidate and adapter.
- Task A's companion contract declares three behavioral checks blocked and one human check unassessed.
- The original bundle's historical record of 42 checker tests and 34 blocked product cases was read, not rerun as part of this work.
- No original GWB requirement or acceptance case was removed or regraded.
- No application repository, AGENTS.md, external coding-agent thread, paid model workflow, or official acceptance record was changed.

The next meaningful validation is an ordinary native first-use task on a real implementation, followed by an unfamiliar intended user's predictions, actions, recovery, and transfer. More structural checks cannot resolve that missing evidence.
