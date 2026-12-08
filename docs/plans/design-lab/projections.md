# Design Lab projections: web, terminal and Rune

SPEC-THEOREM-DESIGN-LAB-1.0, DL-012 and DL-AT-16. A design is one semantic
graph (theorem-design-language, vendored at the commit in
`apps/platinum-desktop/vendor/theorem-design-language.pin`). Every other
surface receives a projection: a derived document that carries what that
surface can draw and lists, by name, what it cannot. No projection claims
parity it does not have, and no consumer drops an unsupported effect
silently.

| Consumer | Projection | Producer | Consumer status |
| --- | --- | --- | --- |
| Theorem UI (web) | `theorem.design-web-projection/1` | `dl::project::web`, written by the Lab's **Export for Theorem UI…** control | Implemented: Theorem UI `src/lib/design-projection.ts`, applied from Settings > Appearance > Custom appearance |
| Terminal (TUI) | `theorem.design-tui-projection/1` | `dl::project::tui` | Contract only. No terminal consumer reads it yet |
| Rune | none of its own; see below | — | Contract only. Rune has no shipped renderer to project onto |

## Web: `theorem.design-web-projection/1`

The target is Theorem UI's appearance owner (`src/lib/appearance.ts`), not
a parallel harness. The projection is shaped as the subset of its
`AppearanceOverrides` it validates:

```json
{
  "schema": "theorem.design-web-projection/1",
  "program_id": "dl1-sha256:…",
  "overrides": {
    "palette": "custom",
    "customPalette": { "name": "Calm", "light": { "ink": "#…" }, "dark": { "ink": "#…" } },
    "materials": { "canvas": "flat", "navigation": "flat", "composer": "liquid",
                   "popover": "liquid", "artifact": "flat", "status": "flat" }
  },
  "unsupported": [ { "role": "composer", "effect": "glass",
                     "consumer": "material `liquid`", "reason": "…" } ],
  "adjustments": [ { "scheme": "light", "token": "redwood-ink",
                     "from": "#3366aa", "to": "#3062a6", "reason": "4.5:1 against …" } ],
  "unresolved": []
}
```

- **Palette.** Exactly the 36 tokens Theorem UI's custom palette accepts
  (the values of `COLOR_ROLES` in `src/lib/appearance-policy.ts`).
  `surface-raised` is not emitted: in a custom palette the web derives it
  from `popover`.
- **Contrast.** Inks are re-solved against every pair of the web's own gate
  (`COLOR_PAIRS`), judged on the emitted 8-bit colors as the web judges
  them. Each move is listed in `adjustments`; a pair the solver cannot meet
  is listed in `unresolved`, and the web gate then refuses the palette.
  Accent hover and pressed fills step away from the on-accent ink.
- **Materials.** pigment to `flat`, paper to `paper`, frost to `glass`,
  glass to `liquid` (an approximation, reported), gradient to `flat` (top
  stop, reported), for the six surfaces the web has.
- **Unsupported, always listed.** Per-role corner geometry, derived
  elevation shadows, spring motion parameters, refraction parity with the
  native backdrop pass, gradients, and role-scoped color pins (web palettes
  are global).

### The Theorem UI consumer

`mapDesignProjection` validates the envelope, keeps only tokens and surfaces
this build knows, and runs the result through `appearanceOverridesSchema`,
the same schema and contrast gate as any other custom appearance.

- A palette that fails the gate is refused with the gate's own messages;
  nothing changes.
- A token, surface or material this build does not know is not applied and
  is reported under **Not taken by this version of Theorem UI**.
- On success, `applyDesignProjection` calls
  `useAppearance.getState().setOverrides` with the palette and materials.
  The preset, sizes, fonts and other overrides stay as they were.
- Settings shows **Not drawn on the web**: every `unsupported` entry, with
  what the web uses instead.

## Terminal: `theorem.design-tui-projection/1`

A terminal draws text cells. The projection maps semantic roles to colors,
attributes and non-color cues; it never draws or simulates a shape,
material, shadow or motion, and says so in `unsupported`.

```json
{
  "schema": "theorem.design-tui-projection/1",
  "program_id": "dl1-sha256:…",
  "light": { "error": { "fg": "#…", "bg": "#…", "fg_256": 160, "bg_256": 224,
                        "bold": true, "underline": false, "cue": "error-octagon" } },
  "dark": { "…": "…" },
  "unsupported": [ { "role": "*", "effect": "shape", "consumer": "terminal cells",
                     "reason": "terminals render text cells; this is never drawn or simulated" } ]
}
```

| Style | Foreground | Background | Attributes | Cue |
| --- | --- | --- | --- | --- |
| `text` | TextPrimary | Canvas | | |
| `metadata` | TextSecondary | terminal default | | |
| `accent` | ActionAccent | terminal default | bold | |
| `link` | ActionAccent | terminal default | underline | |
| `selection` | TextPrimary | Selection | | |
| `focus` | Focus | terminal default | bold, underline | |
| `separator` | Separator | terminal default | | |
| `warning` | AttentionFg | AttentionBg | bold | `warning-triangle` |
| `error` | DangerFg | DangerBg | bold | `error-octagon` |
| `success` | SuccessFg | SuccessBg | bold | `success-check` |
| `approval` | ApprovalFg | ApprovalBg | bold, underline | `approval-shield` |

What a terminal consumer must do:

1. Use `fg`/`bg` (truecolor hex) when the terminal reports 24-bit color, and
   `fg_256`/`bg_256` otherwise. The 256-color indices are the nearest by
   OKLab distance within 16 to 255; the first 16 vary by terminal theme and
   are never chosen. A missing `bg` means the terminal's own background.
2. Render the `cue` beside status text, so status never depends on color
   alone.
3. Show the `unsupported` list wherever it shows the design's name. It must
   not imitate shapes, shadows or materials with box-drawing or shading
   characters and call that the design.
4. Refuse a document whose `schema` it does not know.

Status: the projection and its tests exist in theorem-design-language
(`project::tests::tui_reports_what_it_does_not_draw`). No terminal reads it
yet, so no acceptance test covers a terminal consumer.

## Rune

Rune ("Theo in Rune") is a proposed product surface with no shipped renderer
in Platinum or Theorem UI. It gets no projection of its own until it has one.
When it ships, it takes the projection that matches how it draws:

- through Theorem UI's appearance owner: the web projection, unchanged;
- in terminal cells: the terminal projection;
- with a native renderer of its own: the design graph itself, resolved
  against Rune's declared capabilities (`ResolveOptions::capabilities`), as
  Platinum resolves it. A material whose capability Rune lacks resolves to
  its fallback, with the role's `material_origin` set to `Fallback` and the
  reason (for example "renderer lacks `backdrop`"). Rune shows that reason
  instead of drawing the fallback as if it were the design.

In every case, the rule is the same as for the web and the terminal. Rune
shows what it does not draw, and never reports a design as applied in full
when part of it was dropped.

## Evidence (DL-012, DL-AT-16)

| Claim | Test | Command | Result |
| --- | --- | --- | --- |
| The Lab writes the web projection of the design it shows, and says how many effects the web does not draw | `dl_at_16_web_export_writes_the_theorem_ui_projection` (mounted, `apps/platinum-desktop/crates/platinum-desktop/tests/ui.rs`) | `PLATINUM_DESIGN_EVIDENCE=1 cargo test --locked -p platinum-desktop --test ui dl_at_16_web -- --test-threads=1` | passed at vendor pin `732db3ee30`; writes `apps/platinum-desktop/evidence/web/calm-glass.theorem-ui.json` |
| The projection is a palette the web owner accepts: its 36 tokens, every `COLOR_PAIRS` pair met on the emitted hex | `project::tests::web_palette_passes_the_web_owners_gate_across_accents` and a positive control (theorem-design-language) | `cargo test -p theorem-design-language --lib project` | 5 passed; three mutations each fail the sweep |
| Theorem UI maps that exact file onto its appearance owner, applies it, lists what it does not draw, reports what it does not take, and refuses a palette that fails its gate | `src/lib/design-projection.test.ts`, `src/routes/settings/appearance.test.tsx` (Theorem UI branch `feat/design-lab-web-consumer`, `c49c0cf8`) | `bun test src/lib/design-projection.test.ts src/routes/settings/appearance.test.tsx` | 9 passed; four mutations (no apply, unsupported list dropped, unknown tokens kept, gate skipped) each fail |

The fixture Theorem UI tests is the producer's output byte for byte:
sha256 `e9a843fdbd630dde3b8c62bae1a34bdd68d9ee468f9d3f6140d2552edf6ae86d`, Calm
with accent `#3366aa` and a glass composer. Re-export it whenever the vendor
pin moves, and update the hash in `design-projection.test.ts`.

Limits: the consumer tests run in happy-dom, so they prove the root
attributes and custom properties the owner writes, not the pixels a browser
paints from them. No visual oracle compares the web rendering with the Lab.
