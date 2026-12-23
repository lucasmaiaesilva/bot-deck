# bot-deck design reference

The dashboard uses plain HTML, CSS, and JavaScript with embedded assets.

## Tokens
- Ground `#0B0B0C`, panel `#131315`, line `#2A2A2E`, text `#EDEDED`, muted text `#A3A3AB`
- Accent (working / needs you) `#FF5A1F`, accent text on dark `#FF8A4C`
- Idle bar `#8A8A92`, random button border `#3A3A40`
- Origin labels: openbot `#6BCB77`, claude `#E8B48A`, codex `#2EC4B6`
- Fonts: locally available `JetBrains Mono` for body text and `Space Grotesk` 700 for names and headings. Fonts are not bundled. The body falls back to system monospace, and headings fall back to the system UI font.
- No rounded corners, no gradients except the hazard stripes, no emoji.

## Robot looks

The SVG uses an 11 × 9 grid with crisp edges and visible overflow for headgear and indicators. A look encodes one of 7,680 combinations of 10 body colors, 8 shapes, 16 headgear options, and 6 details. The server keeps each look by machine alias and collector agent ID hash. In Herdr, that ID follows the running occupant through session clears and changes when a different agent takes over the pane. The display name seeds the draw. Draws exclude every reserved combination and minimize color, body, and headgear matches with visible robots. Once all 7,680 combinations are reserved, the server reuses the oldest hidden look. The random button redraws the selected robot for everyone. Cards and the detail stage use the same drawing.

## States and acts

The server tracks activity in memory from discovery. A working robot counts as active when first seen or when doing, prompt, context, output, or turns changes.

| Act | When it appears | Visual treatment |
|---|---|---|
| `type` | Working with activity in the last 20 seconds | 0.6 s hop, alternating 0.2 s frames, blinking eyes |
| `think` | Working with no activity for at least 20 seconds | Thought bubble with alternating 0.7 s frames |
| `wait` | Blocked | Side-to-side shake and blinking eyes |
| `cheer` | For the first 30 seconds after working changes to done or idle | 0.4 s hop and alternating 0.2 s frames |
| `sleep` | Idle or done outside the cheer window | Slow breathing, cycling z's, and body at 55% opacity in its own colors |
| `error` | Stale | Error eyes and a blinking mark |
| `rest` | Unknown | Resting eyes |

Working cards have an orange border and a `>_` tag. Blocked cards have hazard stripes and a `!` tag. Context use of at least 85% shows a battery with a red charge indicator that blinks every second. All animations stop under `prefers-reduced-motion: reduce`, leaving the first frame and all indicators visible. The demo uses fixed acts for its example agents.

## Layout
- Desktop: left = agent cards grid (`minmax(190px, 1fr)`), below it the "tokens spent" widgets; right = detail panel, 340-440px wide.
- Phone: 2-column grid; tapping a card opens the detail as a full screen with Back and random buttons before the status badge.
- Selected card: white ring. On desktop, the random button sits at the upper left of the stage.

All preview identities are fictional. The selected example is Pixel on
`demo-node`, working on `sample-app`.
