# bot-deck design reference

The dashboard uses plain HTML, CSS, and JavaScript with embedded assets.

## Tokens
- Ground `#0B0B0C`, panel `#131315`, line `#2A2A2E`, text `#EDEDED`, muted text `#A3A3AB`
- Accent (working / needs you) `#FF5A1F`, accent text on dark `#FF8A4C`
- Idle sprite body `#D8CFC8`, idle bar `#8A8A92`
- Origin labels: openbot `#6BCB77`, claude `#E8B48A`, codex `#2EC4B6`
- Fonts: locally available `JetBrains Mono` for body text and `Space Grotesk` 700 for names and headings. Fonts are not bundled. The body falls back to system monospace, and headings fall back to the system UI font.
- No rounded corners, no gradients except the hazard stripes, no emoji.

## Sprite (original character, 11 x 9 pixel grid, crisp edges)
Rect list `(x, y, w, h)`:
- antenna tip (per-agent color): `(4,0,3,1)`
- antenna stem (body color): `(5,1,1,1)`
- body: `(2,2,7,6)` and `(1,3,9,4)`
- eyes open (ground color): `(3,4,2,2)` and `(6,4,2,2)`
- eyes asleep (ground color): `(3,5,2,1)` and `(6,5,2,1)`
- feet: `(2,8,2,1)` and `(7,8,2,1)`
The antenna tip color is derived deterministically from the agent id (stable hash into a fixed palette).

## States
| State | Card | Sprite | Motion |
|---|---|---|---|
| working | 2px accent border, bg `#17110E`, `>_` tag | accent body, eyes open | hop (`bob`), eye blink (`wink`), tag blink |
| idle / done | 1px line border, bg panel | pale body, eyes asleep | slow breathe, `z -> zz -> zzz` cycling beside the head |
| blocked (waiting for you) | 2px accent border, hazard stripes scrolling down the Y axis (`scan`), `!` tag | accent body, eyes open | side-to-side shake (`wig`) |
| unknown / stale | muted names and sprites with readable status labels | pale | none |

All animations stop under `prefers-reduced-motion: reduce`; the resting look must be complete without them.

## Layout
- Desktop: left = agent cards grid (`minmax(190px, 1fr)`), below it the "tokens spent" widgets; right = detail panel, 340-440px wide.
- Phone: 2-column grid; tapping a card opens the detail as a full screen with a back link.
- Selected card: white ring.

All preview identities are fictional. The selected example is Pixel on
`demo-node`, working on `sample-app`.
