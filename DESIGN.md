---
name: webfictionpoller
description: The current issue of a magazine that contains only what the owner follows — a flat, typographic, print-born interface with one loud red.
colors:
  ground: "#201e1a"
  rail: "#181613"
  ink: "#efe8d6"
  ink-2: "#b3ab97"
  fill: "#1a1815"
  rule: "#3a352d"
  rule-faint: "#2b2823"
  wash: "rgb(239 232 214 / 0.055)"
  wash-strong: "rgb(239 232 214 / 0.1)"
  scrim: "rgb(12 11 9 / 0.62)"
  plate: "#e5484d"
  plate-ink: "#141210"
  plate-hover: "#d63e44"
  blue: "#5b8def"
  degraded: "#e2b34a"
  failure: "#e5697a"
  ground-day: "#e7e2d4"
  rail-day: "#dcd6c5"
  ink-day: "#17150f"
  ink-2-day: "#55503f"
  fill-day: "#ded8c6"
  rule-day: "#b5ae9c"
  rule-faint-day: "#cfc9b8"
  wash-day: "rgb(23 21 15 / 0.05)"
  wash-strong-day: "rgb(23 21 15 / 0.09)"
  scrim-day: "rgb(23 21 15 / 0.4)"
  plate-day: "#c8102e"
  plate-ink-day: "#f6f1e4"
  plate-hover-day: "#b40e29"
  blue-day: "#1d46c8"
  degraded-day: "#7a5f0d"
  failure-day: "#a13346"
  lead-royalroad: "#3b6fd4"
  lead-spacebattles: "#3f8f4f"
  lead-sufficientvelocity: "#297f90"
  lead-questionablequesting: "#8a5fc2"
  lead-archiveofourown: "#b25963"
  lead-fanfiction: "#5a6f8a"
  lead-noveldex: "#a8651c"
  lead-dreamy: "#b0578a"
  lead-mangadex: "#b05a2a"
  lead-atsumoe: "#7f7516"
  lead-cycle-1: "#467e6c"
  lead-cycle-2: "#8568a3"
  lead-cycle-3: "#617e28"
  lead-cycle-4: "#976d23"
typography:
  display:
    fontFamily: "Archivo Black, Archivo Variable, Archivo, ui-sans-serif, system-ui, sans-serif"
    fontSize: "2.5rem"
    fontWeight: 400
    lineHeight: 1.3
    letterSpacing: "-0.01em"
  headline:
    fontFamily: "Archivo Variable, Archivo, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.375rem"
    fontWeight: 700
    lineHeight: 1.3
  title:
    fontFamily: "Archivo Variable, Archivo, ui-sans-serif, system-ui, sans-serif"
    fontSize: "1.0625rem"
    fontWeight: 600
    lineHeight: 1.3
  body:
    fontFamily: "Archivo Variable, Archivo, ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.9375rem"
    fontWeight: 400
    lineHeight: 1.4
  label:
    fontFamily: "Archivo Variable, Archivo, ui-sans-serif, system-ui, sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 600
    lineHeight: 1.3
rounded:
  ctl: "2px"
components:
  button-primary:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 18px"
    height: "36px"
  button-primary-hover:
    backgroundColor: "color-mix(in oklab, var(--ink) 86%, var(--ground))"
  button-secondary:
    backgroundColor: "{colors.fill}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 18px"
    height: "36px"
  button-quiet:
    textColor: "{colors.ink-2}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 10px"
    height: "36px"
  button-danger:
    textColor: "{colors.failure}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 18px"
    height: "36px"
  input:
    backgroundColor: "{colors.fill}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 12px"
    height: "36px"
  select:
    backgroundColor: "{colors.fill}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 30px 0 12px"
    height: "36px"
  plate:
    backgroundColor: "{colors.plate}"
    textColor: "{colors.plate-ink}"
    rounded: "{rounded.ctl}"
    width: "56px"
    height: "40px"
  plate-read:
    backgroundColor: "transparent"
    textColor: "{colors.ink-2}"
    rounded: "{rounded.ctl}"
    width: "56px"
    height: "40px"
  plate-hover:
    backgroundColor: "{colors.plate-hover}"
    textColor: "{colors.plate-ink}"
    rounded: "{rounded.ctl}"
    width: "56px"
    height: "40px"
  notice:
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "10px 14px"
  toast:
    backgroundColor: "{colors.ground}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "12px 12px 12px 14px"
  menu-item:
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.ctl}"
    padding: "0 10px"
    height: "40px"
  tab-selected:
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    padding: "0 2px"
    height: "36px"
  navitem-current:
    textColor: "{colors.blue}"
    typography: "{typography.body}"
---

# Design System: webfictionpoller

## Overview

**Creative North Star: "The Weekly Issue"**

The interface is the current issue of a magazine that contains only what the owner follows — heir to the Victorian part-issue and the contents page of a weekly manga anthology. A masthead states the issue and its totals; every serial's new part number lands on a red plate, aligned in one column down the page. The world is print-born: ink on paper stock, structure drawn with rules, figures set in tabular numerals, and nothing that a printing press could not do. With the content removed it is still recognisable — a column of red plates under a masthead.

Two renditions of the same page ship at equal fidelity, because the owner reads in bed on a phone as often as at a desk in daylight: **night** (warm charcoal ground, cream ink, a darker rail) and **day** (aged-newsprint stock, black ink). With no recorded choice the server renders no theme attribute: night is the designed default, and day follows a light `prefers-color-scheme`; a manual override (`Auto / Night / Day`) persists in the `wf_theme` cookie and switches without a reload. The interface keeps the name `webfictionpoller` — wordmark, `<title>` suffix, og:site_name — until the owner decides otherwise.

The world refuses the tracker dashboard (summary tiles, cover cards, unread badges) and the literary reading nook (cream-paper serifs, ornaments) by contract, and refuses the previous redesign's generic output ("looks like AI slop": Inter, violet accent, four OKLCH themes, lucide icons) by verdict. There is no icon set: the interface communicates in type, and only three authored SVG marks exist (close, more, chevron-down) where a text label cannot fit.

**Key Characteristics:**

- Flat paper: no shadows, no gradients, no cards, no pills; depth is tonal (rail, fill, washes) and structural (rules).
- One loud red, reserved for part-number plates (and the reader's progress bar); everything else is ink, rule, or a state colour worn as text and a 10px square.
- Archivo everywhere; Archivo Black only for the wordmark and the issue number.
- A six-step type scale — 13 / 15 / 17 / 22 / 30 / 40 px — and tabular numerals for every figure.
- Standard web controls only; the world never supplies the layout, the navigation model or the controls.
- Nothing reloads: state changes are optimistic with pending, confirmed and failed states, a toast, and undo.

## Colors

One warm paper-and-ink palette per rendition, plus a fixed set of source lead colours shared by both. Every token is a CSS custom property redefined under `[data-theme="night"]` and `[data-theme="day"]`; components consume only the semantic names, so a rendition switch re-inks the whole page.

### Primary

- **Plate Red** (`plate`, night `#e5484d` / day `#c8102e`): the one loud colour. Fills the part-number plate and outlines the read plate; also paints the reader's 3px progress bar. `plate-hover` (`#d63e44` / `#b40e29`) is its hover impression; `plate-ink` (`#141210` / `#f6f1e4`) is the numeral printed on it.
- **Wayfinding Blue** (`blue`, night `#5b8def` / day `#1d46c8`): links, the current navigation item, the success square, the checked toggle knob. It never fills a surface.

### Tertiary

- **Slow Amber** (`degraded`, night `#e2b34a` / day `#7a5f0d`): a slow or degraded source — text colour and its 10px square, plus the notice's border mixed to 45%.
- **Correction Rose** (`failure`, night `#e5697a` / day `#a13346`): failures and destructive intent — text colour, the state square, the danger button's border mixed to 55%; never a fill.

### Neutral

- **Ground** (`ground`, night `#201e1a` / day `#e7e2d4`): the page. **Rail** (`rail`, `#181613` / `#dcd6c5`): the navigation column and bottom bar, one step darker (day: one step deeper) than the ground.
- **Ink** (`ink`, `#efe8d6` / `#17150f`): primary text, the primary button's fill, the focus ring, toast and dialog borders, selection background (inverted with the ground). **Faded Ink** (`ink-2`, `#b3ab97` / `#55503f`): fact lines, labels, quiet controls, read rows.
- **Well** (`fill`, `#1a1815` / `#ded8c6`): the recessed ground of inputs, selects, skeletons and code blocks. **Column Rule** (`rule`, `#3a352d` / `#b5ae9c`): 1px structure lines and control borders; **Hairline** (`rule-faint`, `#2b2823` / `#cfc9b8`): the row separators under list rows.
- **Washes** (`wash` / `wash-strong`, ink at 5.5–10% alpha): hover and selected tints on otherwise flat surfaces. **Scrim** (`scrim`): the dialog backdrop.

### Source Leads

Each built-in source owns one lead colour, fixed across both renditions and each chosen to hold at least 3:1 against both grounds: Royal Road `#3b6fd4`, SpaceBattles `#3f8f4f`, Sufficient Velocity `#297f90`, Questionable Questing `#8a5fc2`, Archive of Our Own `#b25963`, FanFiction.net `#5a6f8a`, NovelDex `#a8651c`, Dreamy `#b0578a`, MangaDex `#b05a2a`, atsu.moe `#7f7516`. Custom providers draw from a fixed four-colour cycle (`lead-cycle-1..4`: `#467e6c`, `#8568a3`, `#617e28`, `#976d23`). Leads appear only as the 10px square beside a title (`data-lead` hook in the stylesheet — never an inline style).

### Named Rules

**The One Loud Red Rule.** Plate red fills part-number plates and nothing else gets a saturated fill: state colours are worn as text and a 10px square, notices and dialogs are paper bordered by rules, and the only other red on any page is the reader's progress bar.

**The Ink Inverts Rule.** The primary action of a view is filled with ink on the ground (hover mixes 86% ink / 14% ground) — there is no accent-coloured button in this world.

**The Rules Draw the Page Rule.** Structure is lines, not boxes: a 3px + 1px double rule under the masthead, a 3px ink rule over table heads, 1px rules between rows, and the fold between sections is whitespace.

## Typography

**Display Font — Archivo Black:** self-hosted (woff2, `font-display: swap`), weight 400 only. The voice of the masthead: the wordmark in the rail and the issue number (`No. 14`) on the page. Never used for body emphasis, buttons or links.

**Body Font — Archivo Variable:** self-hosted (woff2, weights 100–900). A grotesque with newspaper manners: even colour in running text, sturdy at 600 for titles, unobtrusive at 400 for facts. Headings weight 700 with `text-wrap: balance`; paragraphs `text-wrap: pretty`. Figures are tabular (`font-variant-numeric: tabular-nums` on the body). Code inside sanitised reading prose keeps the system monospace stack (`ui-monospace, "SF Mono", Menlo, Consolas, monospace`) — mono appears only for code and data, never as costume.

### Hierarchy

- **Display** (Archivo Black 400, 2.5rem/1.3, −0.01em; 1.875rem under 64rem): the masthead issue number only. The rail wordmark is Archivo Black at 1.0625rem, −0.02em.
- **Headline** (700, 1.375rem/1.3): day-group headings ("Today", "Yesterday"), empty-state titles.
- **Title** (600, 1.0625rem/1.3): row titles; dialog titles carry it at 700. Read rows drop to 500 in faded ink; pending rows strike through at 1px.
- **Body** (400–500, 0.9375rem/1.4): running text, masthead meta, navigation, toolbar labels.
- **Label** (600, 0.8125rem/1.3): every control — buttons, tabs, menu items, inputs — and the fact line under a title (at 400–500).

### Named Rules

**The Six-Step Rule.** The scale is 13 / 15 / 17 / 22 / 30 / 40 px and nothing else; line height never drops below 1.3. Plate numerals are figures, not text: 24px/700 on a 56×40 plate, 18px on the phone's 44×34.

**The Tabular Figures Rule.** Every count, total, part number and timestamp sits on tabular numerals, so columns of figures align down the page like classifieds.

## Layout

One fluid column; no page max-width. Desktop (≥64rem): a 220px rail (`220px 1fr` grid) beside the work column, padded 28px (24px 28px 16px masthead, 14px 28px toolbar, roll to 48px below). Phone (<64rem): the rail becomes a fixed five-column bottom bar, 56px tall plus `env(safe-area-inset-bottom)`, and the page pads 18px/16px with 72–88px of foot clearance for the bar. The phone toolbar is a laid-out grid of three rows (search; source + unread + rendition; sort + actions) that refolds at 24rem and again at 22.5rem, keeping the primary action last.

Breakpoints: **64rem** (rail ⇄ bottom bar, control heights, row density), **24rem** and **22.5rem** (toolbar refolds). Row density: 48px minimum on desktop, 44px on the phone; every control clears 36px on desktop and 44px under 64rem. Spacing rhythm runs on a 4px base — gaps of 4, 6, 8, 10, 12; structural steps of 16 (row gutter; 12 on the phone), 18–28 (page and control padding), 38 (rail nav offset), 48–72 (page foot). Groups separate by 22px above a heading against 8px below — more air above a heading than below it.

The reading column (reader shell, a placeholder for the reader wave) measures 68ch at 1.0625rem/1.65 — the one place measure and leading leave the newsprint grid for long-form reading.

### Named Rules

**The 220 and 1fr Rule.** Desktop navigation is a 220px rail and nothing wider; on the phone it is the bottom bar. Navigation reads as navigation: plain text links, the current destination in Wayfinding Blue at 600, no icons, no badges but the count.

**The 44 on the Phone Rule.** Under 64rem every touch target — button, icon button, input, tab, checkbox row, toast dismiss — clears 44px; desktop controls sit at 36px (28px small, inside dense rows and menus).

## Elevation & Depth

The world is flat: there is not a single `box-shadow` in the stylesheet. Depth is tonal and structural — the rail darker than the ground, inputs recessed into `fill`, hover tints as washes, separators as rules. Floating layers exist (bottom bar, reader bar, menus, toasts, skip link) and stack by z-index alone (40, 49–50, 60, 80, 100), each carrying a 1px ink or rule border so its paper edge stays visible. The dialog is the only covered state: its backdrop is `scrim` (ink at 40–62% alpha), and the dialog itself is a bordered slip of ground.

### Shadow Vocabulary

None — and that is the rule. If a future surface seems to need a shadow, it needs a rule, a wash, or a tonal step first; a hard offset shadow is never the answer.

## Shapes

Flat rectangles, one radius for everything: `--radius-ctl: 2px`. Buttons, inputs, selects, notices, toasts, dialogs, menus, plates, hiatus boxes, code blocks and the toggle all share it — the toggle's knob is a 16px square for the same reason. There are no pills, no rounded cards, no circular chips. Corners are the only curves; icons use square line caps to match.

Borders carry the state language: control borders sit at `rule` and darken to `ink` or `ink-2` on hover; danger and state borders are the state colour mixed to ~45–55% with transparent, hardening on hover; the toast and dialog border is full ink, because the slip of paper must read against the page it lands on.

## Components

Every component is a maud renderer over the classes below; the Preact island re-renders the same markup, so taking over from the server is invisible. Motion across all of them: 120ms ease-out colour and border transitions, 160ms entrances, and under `prefers-reduced-motion` every animation and transition is cut while colour feedback stays.

- **Buttons** (`btn`, label voice at 0.8125rem/600): flat rectangles, 36px tall (44px on the phone), padding 0 18px (quiet 0 10px; small 28px desktop / 44px phone). **Primary** fills with ink; **Secondary** is a rule border over `fill`, border hardening to ink on hover; **Quiet** is type only, hovering to full ink over a wash; **Danger** wears the failure colour as text with the border mixed to 55%. Active presses down 1px; disabled and loading drop to opacity 0.7 — loading swaps the label ("Check now" → "Checking…", `aria-busy`) because this world has no spinners.
- **Icon button** (`icon-btn`): a 36×44 square hosting one of the three authored glyphs; `boxed` adds the rule border. Always carries an `aria-label`; nothing visual depends on the glyph alone.
- **Inputs & selects** (`input`, `select`): 36px/44px tall, 1px rule border on `fill`, 2px radius, 0.8125rem text; placeholder in faded ink; hover lifts the border to `ink-2`. The select hides its arrow and draws a 10px chevron glyph instead; checkboxes use the native box with `accent-color: blue`.
- **Toggle** (`toggle`): 42×24, rule border, square 16px knob at 140ms; checked = ink border, `wash-strong` ground, blue knob. Native `role="switch"` semantics.
- **Tabs** (`tab`): text tabs with a 2px ink underline for the selected tab; blue stays reserved for links and navigation.
- **Links** (`link`): Wayfinding Blue, underlined at 45% decoration strength, hardening to full on hover (2px offset). `link--ink` for running text where blue shouts; `link--quiet` for row actions, colourless until hovered to blue. External links say so in their accessible name.
- **Notices** (`notice`): a rule-bordered slip, 10px 14px, carrying a result inline — the state colour appears in the text and as a 10px square, never as a fill. Degraded, failure and success tones; success borrows Wayfinding Blue rather than minting a green.
- **Toast** (`toast`): a bordered slip of ground rising from the foot (160ms, 8px), ink border, state square, title and detail; undo is a small quiet bordered button. One toast on the phone, a few on desktop; same-kind toasts fold into one tally ("Marked 3 chapters read", one Undo for the lot); an error displaces the oldest success, and errors wait 7s where successes wait 4.2s.
- **Dialog** (`dialog`): `min(440px, 100vw − 32px)`, ground paper, ink border, `scrim` backdrop, 160ms rise. Reserved for destructive confirmations; the footer is right-aligned actions over a rule.
- **Menus** (`menu`): native `<details>`, 200px min, 6px padding, ink border; items 40px tall hovering to `wash-strong`; a danger item wears the failure colour. Per-row menus live over the first title line on the phone.
- **Masthead**: `No. <issue>` in Archivo Black at 2.5rem (1.875rem on the phone), date and totals beside it in 0.9375rem faded ink, then the 3px + 1px double rule. A figure the issue has not counted yet renders as an em dash that breathes (`aria-busy`) — never a zero.
- **The plate** (signature): 56×40px of solid Plate Red (44×34 on the phone), radius 2px, the next part's number at 24px/700 (18px on the phone; long numbers compress to 17px/13px), tabular. It is the row's primary link — it opens the next part in the reader. Read rows carry the outline: red border, transparent ground, faded-ink numeral. Plates align in one column down the list's left edge.
- **Source square** (`sq`): the 10px lead-colour square beside every title, mapped by `data-lead`.
- **Rows** (`irow`): `auto 1fr auto` grid, 16px gutter (12px phone), 48px/44px minimum, hairline separator. Title 1.0625rem/600 clamped to two lines; fact line 0.8125rem faded ink, segments joined by spaced middots, the size fact yielding first on the phone. Desktop row actions fade in on hover/focus at the fact line's end; the phone gets a per-row glyph menu. Pending rows strike the title; failed rows raise an error slip that stays until answered.
- **Skeleton rows** (`srow`): loading shapes that echo the real row (plate block, title bar, fact bar) and breathe at 1.4s — no shimmer, no spinners.
- **Table** (`table`): the plain print table for later admin screens — 3px ink rule over the head, 700 heads, hairline separators, wash row hover, right-aligned tabular numerics.
- **Empty state** (`empty`): 72px of air, a 1.375rem/700 title, a faded hint, centred actions.

## Do's and Don'ts

### Do:

- **Do** set text on the six-step scale (13 / 15 / 17 / 22 / 30 / 40 px) with line height ≥ 1.3, and draw every figure in tabular numerals.
- **Do** fill the view's one primary action with ink (`ink` on `ground`) and give everything else a rule border, type, or quiet ink.
- **Do** wear a state as coloured text plus a 10px square (Slow Amber for degraded, Correction Rose for failure, Wayfinding Blue for success) inside a rule-bordered slip.
- **Do** mark every serial with its fixed source lead square, and keep lead colours identical across both renditions.
- **Do** size controls 36px on desktop and ≥ 44px under 64rem, and hold rows to 48px/44px minimums.
- **Do** render a figure that has not been counted as a breathing em dash — the page never claims a zero it does not know.

### Don't:

- **Don't** add shadows, gradients, cards, pills, or any radius above 2px — depth is a rule, a wash, or a tonal step.
- **Don't** mint a second accent or fill large surfaces with state colours: red belongs to plates (and the reader progress bar), blue to links, current navigation, the success square and the checked knob.
- **Don't** ship spinners, shimmer, icon fonts or icon packages: loading swaps the label or breathes, and the only glyphs are the three authored marks (close, more, chevron-down) where a text label cannot fit — navigation and actions name themselves in text.
- **Don't** write inline styles or inline scripts (strict CSP); theme hooks travel as `data-*` attributes resolved by the stylesheet.
- **Don't** stand dashboard furniture in for the roll — no summary tiles, cover cards, unread badges, kickers or eyebrows.
- **Don't** reload the page to change state: optimistic update, toast, undo — the masthead and counts update in place.
