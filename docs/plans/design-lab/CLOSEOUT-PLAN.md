# Design Lab closeout plan

Written 2026-12-08 in response to the independent review of
SPEC-THEOREM-DESIGN-LAB-1.0 at P `c4d478d`, T `6f3539ea36` and W `c49c0cf8`
(verdict: a substantial foundation, not spec-complete). This plan covers
closeout only: no merge, no deploy, no restyle of the desktop, no change to
unrelated user settings. Mutation controls M1 to M8, the typed IR and its
provenance, the AppearanceStore integration, the Metal custom pass, the
Makepad translation, separate material ambiguity and the recorded blockers
stay as they are.

## Pinned heads

| Repo | Branch | Head | Base | Ahead / behind |
| --- | --- | --- | --- | --- |
| Platinum (P) | `feat/design-lab-1.0` | `c4d478d` | `origin/main` `1c488f5` | 29 / 0 |
| Theorem (T) | `feat/pattern-language-1.0` | `6f3539ea36` | `origin/main` `ce442e7081` | 13 / 0 |
| Theorem UI (W) | `feat/design-lab-web-consumer` | `c49c0cf8` | `origin/main` `90b21a3b` | 1 / 0 |

All three are pushed. A change made during closeout lands as new commits on
these branches; nothing is rewritten, so each head above stays recoverable.

## Platinum reconciliation

| Branch | Head | Relation |
| --- | --- | --- |
| `origin/main` | `1c488f5` | Squash of PR #29. Its tree equals `origin/feat/platinum-desktop-1.0` `e00a355` (no file differs). P starts here. |
| `feat/platinum-desktop-1.0` (local) | `2f4188f` | `e00a355` plus 11 unpushed commits from 2026-12-06 and 07 (refactors and tests, 8 files). The only work past main on the desktop line, so the Pass 5 candidate. Four files overlap P: `platinum-core/src/appearance.rs`, `platinum-desktop/src/controller.rs`, `platinum-desktop/tests/ui.rs`, `platinum-theorem/src/chat_client.rs`. |
| `feat/ladybird-lb-01` (local only) | `7e3bb0e` | `e9b324a` (Pass 4 corrections) plus 5 commits: pristine GPUI import, `patch.crates-io`, BGRA surfaces, painted-region sampling (two commits). Not pushed. |

Merge bases: P with either desktop line or LB-01 is `4724f7d`; desktop-1.0
with LB-01 is `e9b324a`. No branch is named Pass 5.

GPUI: both P (`00e82db`) and LB-01 (`6be0b81`) start by vendoring
`gpui-pre` and `gpui-pre-apple` 0.3.15 from crates.io, and those two trees
are byte-identical. The two patch sets therefore share an exact common
ancestor and combine as three-way patches on one vendored copy; there is no
second fork to reconcile. LB-01 changes `metal_renderer.rs`,
`shaders.metal`, both copies of `scene.rs`, `elements/surface.rs`,
`window.rs`, `text_system.rs` and the workspace manifest, which are the same
files P's GPU-001/005 patches touch.

The LB-01 lane checkout holds 9 uncommitted files dated 2026-12-07 (another
lane's work, including a new `crates/platinum-surface`). Closeout does not
touch them. Integration uses the committed `7e3bb0e`; that WIP and a
Ladybird build remain prerequisites for LB-AT-03 and LB-AT-04.

## Order

Each step lands as small commits with an oracle that fails before the change
and passes after it. A row whose oracle did not run stays `not run`.

1. **Role renderer (P, P0).** One projection from the resolved design's
   effective material to GPUI paint: glass through the renderer's backdrop
   primitive with the design's own optical parameters, clipped to the role's
   exact outline (frost is the IR's translucent tint, with no backdrop
   sampling, and paints as one); paper grain drawn or named as degraded; the
   effective capability shown per role. Oracles: a Metal pixel test that
   changes one optical parameter over a moving high-contrast backdrop in the
   Lab's composer specimen and in the workbench composer under preview, and
   a mutation that removes the backdrop from the role path (must fail).
   Fallback, reduced transparency, contrast, two windows and backing scale
   are covered by the same driver.
2. **Activation authority (T, P0), in parallel with 1.** Bind an approval to
   operation, tenant, principal, scope, revision or explicit clear, expected
   base, expiry and nonce through the existing agency approval owner; refuse
   altered targets, replays, the wrong principal and expired approvals.
   Write receipt and selection atomically with a compare-and-set on the
   scope's base, with fault injection at each write, concurrent same-base
   activations (exactly one winner) and idempotent retries. Least-privilege
   scopes per operation at the api door, with negative tests. Remote
   activation stays refused until this lands.
3. **Desired versus effective (P, after 2).** The local AppearanceStore
   stays the only presentation owner. An authorized revision becomes a local
   preview and commit with a readback and an apply receipt; the Lab shows
   desired and effective separately.
4. **Integration (P, after 1).** In an isolated worktree, combine P,
   `2f4188f` and `7e3bb0e` on one vendored GPUI. Add protected and external
   surface exclusion (with the sample margin) to `plan_backdrops`, test it at
   the real imported-surface path, and rerun the preview, restore, resize and
   two-window cases. The dependency and bundle guards stay browser-free.
5. **Server witness (T).** Build the real server in the pooled slot within
   the disk limit (5.6 GiB free on the SSD at writing) and run Lab to service
   over HTTP for PL-AT-01, 09 and 10. If it does not fit, the blocker is
   named with its measured size.
6. **Pattern Language loop (P1).** Crop before transfer with size checks,
   explicit local or shared destination, stale-completion rejection,
   `tool_result_fetch` retrieval, compose onto the existing recipe with a
   preview diff and undo (full replace stays an explicit choice), visual
   alternatives, and the remaining service operations through the Lab.
7. **Verification rigor (P1).** Split partial ledger rows, a real-browser
   mounted consumer for W, segmented selection in the accessibility tree,
   whole-window screenshots at narrow, wide, light and dark, presentation
   tokens, CLI surface regeneration, `skill_corpus`, clippy, format, and the
   planning-pack hash diagnosed at base and head.

The live display profile runs only when the machine is unlocked and free;
closeout never unlocks it or deletes caches to force it.
