---
version: 1
slug: "crates-wf-ui-src-pages-inbox-rs"
primary_target: "crates/wf-ui/src/pages/inbox.rs"
related_targets: ["ui/src/app.css","crates/wf-ui/src/shell/mod.rs","crates/wf-ui/src/components/mod.rs"]
---

# Inbox: surface brief

## Scope

The Inbox page (route `/`) of webfictionpoller, plus the visual world and the component system it establishes for every later surface (Library, Discover, Work, Sync, Admin, the text reader and the comic reader). Mode: Operate.

## Audience and job

The owner (see PRODUCT.md). The job: in seconds, see which serials have a new part; open the next part in the reader or at the source; keep their place; clear the inbox.

## What this surface must prove

Everything the owner follows, what is new in it, and where they left off, in one glance, on a phone as much as on a desktop, with nothing waiting.

## Proof on screen

Real counts in the masthead; the resume row first; the column of part plates; one degraded source and one hiatus state visible without hunting.

## Constraints

- Functional: the capabilities and constraints in PRODUCT.md. State changes are optimistic with pending, confirmed and failed states and undo; nothing reloads the page; opening a chapter never marks it read; strict CSP with no inline scripts and no inline style attributes; self-hosted fonts; installable PWA.
- Phone and desktop are equal. 390 × 844 is designed, not squeezed.
- Standard web controls only. The world never supplies the layout, the navigation model or the controls.
- This round renders from a view-model with demonstration data (labelled in the styleguide). Real endpoints arrive in a later wave.

## Direction contract

Development-only. Never copy it into implementation source or anything the browser receives.

### THESIS

The Inbox is the current issue of a magazine that contains only what the owner follows: a masthead that states the issue and its totals, and every serial's new part number on a red plate. It refuses the tracker dashboard (summary tiles, cover cards, unread badges) and the literary reading nook (cream paper, serif titles, ornaments).

### OWN-WORLD

Night: warm charcoal ground, cream ink, a darker rail. Day: aged newsprint stock, black ink. One loud red is reserved for the part plates and nothing else. A double rule under the masthead. Archivo for everything; Archivo Black for the wordmark and the issue number. A small solid square in the source's lead colour beside each title. Flat rectangles with at most a 2 px radius; no shadows, no gradients, no cards, no pills. With the content removed it is still recognisable: a column of red plates under a masthead.

### STORY

The owner opens the page and reads what landed. The masthead gives the issue number, the date, today's totals and the week's. The resume row sits first, saying where they stopped. Under Today, each arrival is a plate with its part number; the owner opens the next part here or at the source, or marks the row read, which files it away and can be undone. Yesterday follows, then earlier days of the issue. A serial on hiatus says so in a small box; a slow source says so in one line with a retry.

### FIRST VIEWPORT

Desktop, 1440 × 900: a 220 px rail (wordmark in Archivo Black; Inbox current; Library, Discover, Sync, Admin; unread count at the foot). In the work area, the masthead band (issue number at 40 px Archivo Black; date and totals beside it at 15 px; a 3 px and a 1 px rule under it), one toolbar row (search, source select, unread-only checkbox, sort select, Check now), the degraded-source line when true, then the resume row and about nine Today rows before Yesterday begins. A row: a 56 × 40 px red plate with the part number at 24 px weight 700, a 10 px lead-colour square, the title at 17 px weight 600, and a 13 px fact line. Phone, 390 × 844: the rail becomes a bottom bar; the masthead shrinks to a 30 px issue number; plates are 44 × 34 px with 18 px numerals; about seven rows are visible; every row is at least 44 px tall.

### FORM

The roll (seed:f6e099ca22a76e57) assigned candidate 4 of the grounded list and dealt six catalog challengers. On 2026-12-11 the owner chose the pick card instead: candidate 1, Weekly Issue, the contents page of a weekly manga anthology, heir to the Victorian part-issue. Code-led, no image generation. Composition reference: `.impeccable/mocks/decision/model-pick.html` (a local working file in the UI worktree, not committed).

### FINISH

"unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance"

## Open decisions

- Whether the interface keeps calling the product `webfictionpoller`. The owner waived it; the build keeps the repository name until the owner says otherwise.
- Theme count and default. The owner waived it. The physical scene (reading in bed on a phone as often as at a desk in daylight) makes this round ship a night and a day rendition of equal fidelity, following the system setting with a manual override.
