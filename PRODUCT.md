# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

One person: the owner. They follow several hundred serialised stories at once (about 680 works and 32,000 chapters in production) across forum fiction (SpaceBattles, Sufficient Velocity, Questionable Questing), Royal Road, FanFiction.net, Archive of Our Own, NovelDex, Dreamy, and manga (MangaDex, atsu.moe). Self-hosted, single account, opened many times a day for a few seconds and sometimes for an hour of reading.

Confirmed by the owner on 2026-12-11:

- Day to day they triage new chapters, then read about as often in the built-in reader as at the source site. They also have long catch-up sessions inside the app, offline copies included. Library housekeeping (statuses, ratings, organizing) is not what they mostly do.
- Desktop and phone are used about equally. Neither is the secondary device.
- Nothing is sacred in the redesign: the product name as it appears in the interface, the number and kind of themes, and the density of the screens carry no commitment.

## Product Purpose

Tell the owner, in seconds, which of their stories updated; get them into the next chapter, here or at the source; keep their place and their library across every source. It exists because checking each site by hand does not scale to hundreds of serials, and because the previous version was slow to sync, unpleasant to look at, and unreliable at saving and showing progress.

## Positioning

One inbox for every serial the owner follows, where an unchanged check costs a 304 and zero bytes. The same library is a cross-source metasearch (NovelDex, atsu.moe, SpaceBattles and the rest) and syncs with atsu.moe. Prose and manga are first-class together, not two parallel libraries.

## Operating Context

- Daily: open the app, see what arrived, triage it (read now in the app or at the source, leave it for later, mark it read), continue a story.
- Longer: catch-up reading sessions in the text and comic readers, including offline copies.
- Sometimes: statuses, ratings, alternate sources per work, archive policy, atsu.moe sync, provider credentials.
- Administration: engine health, activity, storage, API tokens, import and export, OPDS and OPML.
- Devices: a desktop browser and a phone, equally.
- Sources carry their own vocabulary: threadmarks on forums, chapters on Royal Road and fanfiction sites, chapters and page counts on manga sources.

## Capabilities and Constraints

Confirmed by the owner's request and the approved design:

- Pages: Inbox, Library, Discover (metasearch), Work, Text reader, Comic reader, Sync, Admin.
- Every state change is optimistic with pending, confirmed and failed states, a toast, undo for destructive actions, and no full-page reload. Adding a work shows live stages and the real chapter count.
- Text reader: typographic settings, progress as a fraction plus a text anchor, keyboard shortcuts, next-chapter prefetch. Comic reader: vertical and paged (LTR/RTL) modes, progress that restores, "Continue reading" everywhere.
- Reading is never marked read by opening a chapter.
- Server-rendered HTML (Rust, maud) with small TypeScript islands (Preact and signals) and Tailwind v4. No WASM.
- Strict CSP: no inline scripts, no eval. Fonts are self-hosted; no third-party requests.
- Installable PWA with offline reading.
- `/api/v1`, OPDS 1.2 and OPML are kept for existing clients.
- Text and comics share one data model and one vocabulary: work, source, chapter, provider, inbox, library, track, archive policy, sync.

Explicitly undecided: whether the interface keeps calling the product `webfictionpoller` (the repository and binary name), how many themes exist and which is the default, and the screen density. The owner waived all three on 2026-12-11, so the design may decide them; record the decision in the design system document, not here.

## Brand Commitments

- Repository and binary name: `webfictionpoller`. It is not a commitment for the interface.
- No logo, colour or typeface is a commitment. The legacy crimson-on-dark-grey palette is not a commitment: the owner called that site "fairly terrible".
- Owner's design feedback, 2026-12-11, on the first redesign pass: "Style looks like AI slop." That pass used Inter, a violet accent, four OKLCH themes, Tailwind and lucide icons. The interface must not read as generic generated output.
- Owner's choice, 2026-12-11, from five presented directions for the Inbox: "Weekly Issue". The visual direction lives in the Inbox surface brief and the design system document.

## Evidence on Hand

- Legacy UI audit with every defect ranked: `docs/breakdown/03-frontend-and-ux.md` on branch `rework/rust`.
- Architecture and functional design: `docs/ARCHITECTURE.md` on branch `rework/rust` (sections 10 and 11 cover the UI).
- Real samples from every source (feeds, chapter lists, pages): `crates/wf-engines/fixtures/` on branch `rework/rust`. Usable as realistic demonstration data; label it as such.
- First-viewport sketch of the chosen direction, selected by the owner: `.impeccable/mocks/decision/model-pick.html` in the UI worktree (a local working file, not committed).
- Not on hand: a logo, a cover library, screenshots of the legacy UI.

## Product Principles

1. Speed is part of the interface: nothing blocks, nothing reloads, an unchanged check costs nothing.
2. Reading is the job. Everything else exists to get the owner into the next chapter, here or at the source, and back to their place.
3. Every action reports its real outcome. No silent successes, no permanent failures without a retry.
4. One library, one vocabulary, for prose and manga and every source.
5. Show what is true: real counts, real progress, real errors. (Derived by the integrator from "make no mistakes" and the feedback above; not stated by the owner.)

## Accessibility & Inclusion

Long reading sessions on a phone as often as a desktop. Body text contrast of at least 4.5:1, touch targets of at least 44 px on the phone, a fully keyboard-operable interface, `prefers-reduced-motion` honoured, and a pure-black night theme for reading.
