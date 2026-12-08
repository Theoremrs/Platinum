# Design Lab GPU evidence: fidelity seal

Every collage the Design Lab GPU oracles emit is listed here, with its sha256 at Platinum `b0130bb`,
or at `f87029c` (P-GLASS) for the five role glass collages, or at the integration head `6004b98` for
`lab/gpu-particles.png` (see its row). The P-GLASS evidence run reproduced
every earlier collage byte for byte.
The sealer opens each collage and signs the row.

The agent that produced the collages viewed every one of them, and recorded below what it saw. That
viewing is not a seal: a seal needs a human to open the collage. Until a human has signed a row, its
status is **unsealed**.

## How to read a collage

- **Three-panel collages** run left to right: reference or control, render, then a diff heatmap.
  - Black means identical.
  - Yellow means a channel difference within the declared tolerance.
  - Red means a difference over tolerance. In a motion collage the tolerance is 0, so all movement
    shows red.
- **Collages for the Makepad-translated SDF material** compare against CPU references at the
  Makepad pin `15cf31c`. Those references are listed in `apps/platinum-desktop/evidence/LEDGER.md`.
- **Glass, particle and skin collages** compare against a control render or an earlier frame. They
  have no upstream reference, because those materials are Platinum's own design and are not
  translated from a source.
- **Workbench collages** compare two previews of the mounted workbench. The candidates come from one
  recipe and differ in a single slot, so the heatmap shows only that slot's surface.

Paths are relative to `apps/platinum-desktop`.

| Collage | sha256 | Oracle | Compares | Agent viewing (2026-12-08) | Sealed by | Status |
| --- | --- | --- | --- | --- | --- | --- |
| `evidence/collages/gpu/sdf-material@shapes.png` | `d778107b133dbcc6f306e5cb0d2e43c47e5d014ff91f02a386093d217e894c4a` | static | CPU reference at `15cf31c` \| Metal render \| heatmap | Shapes, union and stroke look identical. The heatmap is all black (max error 0). | | unsealed |
| `evidence/collages/gpu/sdf-material@gloop.png` | `8485a265a8534f903e9e999f1cab2d76279afd22b6bdeeb880e2287781b19e72` | static | same | Gloop, subtract ring and blurred dot look identical. Yellow on the ring is within tolerance (max 1 per channel); no red. | | unsealed |
| `evidence/collages/gpu/sdf-material@shadow.png` | `23e08caa0b7dafedfdb3531b44476bd9e1f41f18010931aedf6fd6b5a84ae839` | static | same | The rounded box's Gauss shadow and the clipped disc look identical. Yellow only on the disc, within tolerance; no red. | | unsealed |
| `evidence/collages/gpu/sdf-material@pattern.png` | `bb68d80e9fdd1b889908206b0755285d07b3665e58b23ccadf0022fa481f09dc` | static | same | The checker disc and noise card look identical. The heatmap is all black. | | unsealed |
| `evidence/collages/gpu/glass-grid.png` | `57bebb66dc2942ecf63fe8e29028ce9ac437e1b11fbfeab8ac8de33d4ba49b9d` | static | tint-only control \| refractive glass \| heatmap | The grid bends only inside the glass panel. The difference is confined to the panel's bounds and its text. | | unsealed |
| `evidence/collages/gpu/glass-grid-story.png` | `d13d3c2d6c62f2c70d24e0e2c4a13f14aa026d830be697bae3b288a225f1962d` | interaction | without overlay \| with overlay \| heatmap | The only difference is the overlay button. The glass panels beneath it are unchanged, so the glass does not sample the overlay. | | unsealed |
| `evidence/collages/gpu/glass-fallback-reduced-transparency.png` | `aebcab5918d6e0c0ef0db6606102f50a14bb414ee9f214a619f9328c6f0615cb` | static | glass material \| opaque fallback \| heatmap | The fallback is opaque and names its reason ("Fallback: opaque, because reduce transparency is on"). The button and status stay in place and readable. The difference is the whole panel, as expected. | | unsealed |
| `evidence/collages/gpu/particles.png` | `f09b44bdb7dab7a125b92d720cb5f096f9a4c0078cf6ac54fdb86be767dfb8eb` | motion | frame \| frame 400 ms later \| heatmap | Streams of particles move between the frames, and the heatmap shows movement across the field. | | unsealed |
| `evidence/collages/gpu/particles-sequence.png` | `a517fbd3a22bbd5e54d380404b81de614b684975dc1b6fe8d4f4827e12cc1ddd` | motion | four frames in sequence | The flow advances continuously across the four frames. Nothing jumps or blanks. | | unsealed |
| `evidence/collages/lab/gpu-particles.png` | `deb8e4f36aa5b78510611543c8789ac8faf9f554d54f3e79b11796a58a416cb8` | motion | the Lab's GPU stage, two frames 400 ms apart \| heatmap | Particles fill the 480 x 240 pt stage in the real Lab window. The heatmap shows motion across the stage. This is the first frame pair; it reproduced byte for byte across four runs at `b0130bb` (sha256 `57ef4c0c09184b5bca6236a82f4822701c6aba27bfb64d9b1fe4534b302798ac`). At the integration head (`6004b98`, Design Lab closeout step 4) only its first frame reproduced: the frames are 400 ms of wall-clock time apart, and on a loaded machine two runs of one tree differed in 38,538 pixels (frame 2 and the heatmap). Viewed again at the new hash; it shows the same. The second pair's pixel count varies between runs and is not drawn. | | unsealed |
| `evidence/collages/workbench/composer-corner.png` | `0e3a33e799a05a45687b94a4fbc8d05bc0392d3cfadb7258186c09fa13860a52` | static | Calm's composer, corner 14 \| the same with corner 28 \| heatmap | The composer's four corners grow rounder and nothing else moves: placeholder, model picker and send button stay put. Red only at the four corners and their shadow; the rest of the strip is black. The thin vertical line at the far left is the sidebar's trailing edge, inside the 24 pt shadow margin, and is identical in both. | | unsealed |
| `evidence/collages/workbench/navigation-material.png` | `2ee26372205f8d5044022efbd838e4d7adcc9a9dc3e107a7d53036868e6b85c8` | static | sidebar on material `canvas` \| on `selection` \| heatmap | The sidebar ground turns from near-black to a warm brown. Labels, icons, the filter field and the selected "Design preview" row are unchanged. The heatmap is red across the ground and black on the selected row and text. The design's edge shows only on the sidebar's trailing side; the leading edge and the top under the title bar show no line. | | unsealed |
| `evidence/collages/workbench/committed-and-preview.png` | `2d3645e24af705be1d3d1a9d891bc1eb048a1ff092c75321bca8440533927241` | static | built-in theme \| Calm previewed on the workbench \| heatmap | The whole window takes Calm's warmer palette, and the composer takes Calm's lighter surface with a visible outline. Layout, text and the composer's position are unchanged. The heatmap is red almost everywhere, as expected for a palette change. | | unsealed |
| `evidence/collages/workbench/cancel-restores.png` | `bf2e23e9cc7c2216e65c1f83d314a0bdadeda1f5cc37dee99307967ab2713e12` | static | committed frame \| after Cancel \| heatmap | The two windows look identical, and the heatmap is all black (0 differing pixels). | | unsealed |
| `evidence/collages/lab/gpu-skin.png` | `4cc83523e93665c52b31159b93b94c374f808ac3311c636a9bb0d46682bcceee` | static | the Lab's skin, one steady frame | A fine grain gradient with rounded corners. "Action on the skin" is drawn above the skin and is readable. | | unsealed |
| `evidence/collages/lab/glass-blur-0-vs-16.png` | `b4cb8d110281b9a4c1897dd0578c74ea9f31593a061e9b72840f37f61e9f2d46` | static | the Lab's glass composer over stripes, blur 0 \| blur 16 \| heatmap (tolerance 0) | At blur 0 the stripes show through the composer, dimmed by its tint. At blur 16 they smooth to an almost even warm gray under the composer, and the stripes around it are unchanged. The heatmap is red across the composer's interior. It is black outside the composer and on the placeholder, the attachment icon and the send button. (P-GLASS `f87029c`) | | unsealed |
| `evidence/collages/lab/glass-refraction-0-vs-12.png` | `1ce15a5b44a8fa8ffd96a179a01b546d63d86533253898859107955e83cb6a51` | static | the same composer, refraction 0 \| refraction 12 \| heatmap (tolerance 0) | With refraction 12 the stripes bend in a narrow band along the rim, most visibly at the left and right ends. The heatmap is red only in that band, and black in the deep interior and outside. (P-GLASS) | | unsealed |
| `evidence/collages/lab/glass-follows-moving-backdrop.png` | `39ea475ca37936f82fb16df6cd9b655f199f418989981dd4d7c173d4b41448aa` | motion | the stripes at one phase \| moved \| heatmap (tolerance 0) | The stripes move both inside and outside the composer, so the heatmap is red everywhere except the composer's text and controls. This collage shows only that the glass follows the scene. That pigment does not follow it is measured (0 pixels in the band) and is not drawn. (P-GLASS) | | unsealed |
| `evidence/collages/workbench/composer-glass.png` | `37a1d558cd8899a0b8cacf265e09fab4d7b74acea54da71104a71c7f06591745` | static | pigment candidate \| glass candidate, previewed on a real thread \| heatmap (tolerance 0) | By eye the two composers look almost the same: the workbench composer sits over the plain dark ground, so its glass samples a uniform scene. The heatmap is red across the composer's interior only. It is black outside it, on the "Local Theorem" footer and on the composer's text and controls. (P-GLASS) | | unsealed |
| `evidence/collages/workbench/composer-edge-light.png` | `53a28999e0d9fda76fca9c0139aaf7a9de59ca17c9b3cf34f8fab47a9cc90205` | static | glass composer, edge light 0 \| edge light 0.8 \| heatmap (tolerance 0) | The two frames are hard to tell apart by eye. The heatmap is faint red only along the composer's rim, clearest at the four corners, and black in the interior and outside. The light is 1.5 device px wide. (P-GLASS) | | unsealed |

## To seal

1. Open each collage at its path.
2. Write your name in **Sealed by** and change **Status** to `sealed` or `rejected: <reason>`.
3. Commit the change.

If a collage's sha256 no longer matches the file, rerun this command and view the collage again:

```sh
PLATINUM_GPU_EVIDENCE=1 cargo test --locked -p platinum-desktop --test gpu
```
