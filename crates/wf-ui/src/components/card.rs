//! Cards, covers, skeletons, empty states and stat tiles.

use maud::{Markup, Render, html};

use crate::components::button::Button;
use crate::icons::Icon;

/// A bordered surface. Prefer `Card` over raw `div.card` so headers and
/// footers stay consistent.
#[derive(Debug, Clone)]
pub struct Card {
    body: Markup,
    title: Option<String>,
    actions: Option<Markup>,
    footer: Option<Markup>,
    raised: bool,
}

impl Card {
    /// Body-only card.
    #[must_use]
    pub fn new(body: Markup) -> Self {
        Self {
            body,
            title: None,
            actions: None,
            footer: None,
            raised: false,
        }
    }

    /// Card with a header title.
    #[must_use]
    pub fn titled(title: impl Into<String>, body: Markup) -> Self {
        Self::new(body).with_title(title)
    }

    /// Sets the header title (plain text; escaped).
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Right-aligned header controls.
    #[must_use]
    pub fn with_actions(mut self, actions: Markup) -> Self {
        self.actions = Some(actions);
        self
    }

    /// Adds a footer row.
    #[must_use]
    pub fn with_footer(mut self, footer: Markup) -> Self {
        self.footer = Some(footer);
        self
    }

    /// Uses the raised surface (menus, hover panels).
    #[must_use]
    pub fn raised(mut self, on: bool) -> Self {
        self.raised = on;
        self
    }
}

impl Render for Card {
    fn render(&self) -> Markup {
        let class = if self.raised {
            "card card--raised"
        } else {
            "card"
        };
        html! {
            section class=(class) {
                @if let Some(title) = &self.title {
                    header.card__header {
                        h2.card__title { (title) }
                        @if let Some(actions) = &self.actions {
                            (actions)
                        }
                    }
                }
                div.card__body { (self.body) }
                @if let Some(footer) = &self.footer {
                    footer.card__footer { (footer) }
                }
            }
        }
    }
}

/// What a cover shows: a real image, a gradient placeholder with the work's
/// initial, or a loading shimmer.
#[derive(Debug, Clone)]
pub enum CoverImage<'a> {
    /// Fetched cover art.
    Image {
        src: &'a str,
        /// Always present: covers are meaningful content.
        alt: &'a str,
    },
    /// No art yet — gradient + initial.
    Placeholder { initial: char },
    /// Loading — shimmer block reserving the 2:3 box.
    Skeleton,
}

/// Cover size preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverSize {
    /// 56 px — dense feed rows.
    Sm,
    /// 108 px — work cards.
    Md,
    /// 160 px — detail pages.
    Lg,
    /// Full width of its container (grids).
    Fill,
}

impl CoverSize {
    const CLASS: fn(Self) -> &'static str = |s| match s {
        CoverSize::Sm => "cover--sm",
        CoverSize::Md => "cover--md",
        CoverSize::Lg => "cover--lg",
        CoverSize::Fill => "",
    };
}

/// A 2:3 cover with skeleton shimmer and gradient placeholder.
#[derive(Debug, Clone)]
pub struct Cover<'a> {
    image: CoverImage<'a>,
    size: CoverSize,
}

impl<'a> Cover<'a> {
    #[must_use]
    pub fn new(image: CoverImage<'a>) -> Self {
        Self {
            image,
            size: CoverSize::Fill,
        }
    }

    #[must_use]
    pub fn size(mut self, size: CoverSize) -> Self {
        self.size = size;
        self
    }
}

impl Render for Cover<'_> {
    fn render(&self) -> Markup {
        let size_class = CoverSize::CLASS(self.size);
        let (extra_class, inner) = match &self.image {
            CoverImage::Image { src, alt } => (
                "",
                html! {
                    img.cover__img src=(src) alt=(alt) loading="lazy" decoding="async";
                },
            ),
            CoverImage::Placeholder { initial } => (
                "cover--empty",
                html! {
                    span.cover__initial aria-hidden="true" { (initial) }
                },
            ),
            CoverImage::Skeleton => (
                "",
                html! {
                    div.cover__skeleton {}
                    span.sr-only { "Cover loading…" }
                },
            ),
        };
        html! {
            div class=(format!("cover {size_class} {extra_class}")) {
                (inner)
            }
        }
    }
}

/// A row of shimmering placeholder lines, for loading lists.
#[derive(Debug, Clone, Copy)]
pub struct SkeletonRow {
    /// Number of rows to render.
    pub rows: usize,
    /// With a square avatar/cover block.
    pub with_thumb: bool,
}

impl SkeletonRow {
    #[must_use]
    pub fn new(rows: usize) -> Self {
        Self {
            rows,
            with_thumb: false,
        }
    }

    #[must_use]
    pub fn with_thumb(mut self, on: bool) -> Self {
        self.with_thumb = on;
        self
    }
}

impl Render for SkeletonRow {
    fn render(&self) -> Markup {
        html! {
            div aria-hidden="true" {
                @for _ in 0..self.rows {
                    div.skeleton-row {
                        @if self.with_thumb {
                            div.skeleton style="width:56px;height:56px;border-radius:8px;flex:none" {}
                        }
                        div style="flex:1;display:flex;flex-direction:column;gap:8px" {
                            div.skeleton.skeleton--title {}
                            div.skeleton.skeleton--text style="width:45%" {}
                        }
                    }
                }
            }
        }
    }
}

/// Empty state: icon, title, hint, and an optional action.
#[derive(Debug, Clone)]
pub struct EmptyState<'a> {
    icon: Icon,
    title: &'a str,
    hint: Option<&'a str>,
    action: Option<Button<'a>>,
}

impl<'a> EmptyState<'a> {
    #[must_use]
    pub fn new(icon: Icon, title: &'a str) -> Self {
        Self {
            icon,
            title,
            hint: None,
            action: None,
        }
    }

    #[must_use]
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    #[must_use]
    pub fn action(mut self, action: Button<'a>) -> Self {
        self.action = Some(action);
        self
    }
}

impl Render for EmptyState<'_> {
    fn render(&self) -> Markup {
        html! {
            div.empty role="status" {
                div.empty__icon { (self.icon.svg()) }
                p.empty__title { (self.title) }
                @if let Some(hint) = self.hint {
                    p.empty__hint { (hint) }
                }
                @if let Some(action) = &self.action {
                    (action)
                }
            }
        }
    }
}

/// A KV stat tile.
#[derive(Debug, Clone)]
pub struct Stat<'a> {
    label: &'a str,
    value: &'a str,
    hint: Option<&'a str>,
    icon: Option<Icon>,
}

impl<'a> Stat<'a> {
    #[must_use]
    pub fn new(label: &'a str, value: &'a str) -> Self {
        Self {
            label,
            value,
            hint: None,
            icon: None,
        }
    }

    #[must_use]
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl Render for Stat<'_> {
    fn render(&self) -> Markup {
        html! {
            div.stat {
                div.stat__label {
                    @if let Some(icon) = self.icon {
                        (icon.svg())
                    }
                    (self.label)
                }
                div.stat__value { (self.value) }
                @if let Some(hint) = self.hint {
                    div.stat__hint { (hint) }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(m: Markup) -> String {
        m.into_string()
    }

    #[test]
    fn card_parts_render_in_order() {
        let html = s(Card::titled("Library", html! { p { "body" } })
            .with_actions(html! { span { "act" } })
            .with_footer(html! { span { "foot" } })
            .render());
        assert!(html.contains("<section class=\"card\">"));
        assert!(html.contains("card__header"));
        assert!(html.contains("card__title\">Library<"));
        assert!(html.find("card__body").unwrap() > html.find("card__header").unwrap());
        assert!(html.contains("card__footer"));
    }

    #[test]
    fn cover_placeholder_uses_initial() {
        let html = s(Cover::new(CoverImage::Placeholder { initial: 'W' }).render());
        assert!(html.contains("cover--empty"));
        assert!(html.contains(">W</span>"));
        assert!(!html.contains("aspect-ratio"));
    }

    #[test]
    fn cover_image_and_skeleton() {
        let img = s(Cover::new(CoverImage::Image {
            src: "/c.jpg",
            alt: "Worm",
        })
        .render());
        assert!(img.contains("src=\"/c.jpg\""));
        assert!(img.contains("alt=\"Worm\""));
        assert!(img.contains("loading=\"lazy\""));
        let skel = s(Cover::new(CoverImage::Skeleton).render());
        assert!(skel.contains("cover__skeleton"));
    }

    #[test]
    fn empty_state_renders_all_parts() {
        let html = s(EmptyState::new(Icon::Inbox, "Nothing here")
            .hint("Try adding a work")
            .action(Button::secondary("Add"))
            .render());
        assert!(html.contains("empty__title\">Nothing here<"));
        assert!(html.contains("empty__hint"));
        assert!(html.contains("btn--secondary"));
    }

    #[test]
    fn stat_tile() {
        let html = s(Stat::new("Unread", "42")
            .hint("since Monday")
            .icon(Icon::Inbox)
            .render());
        assert!(html.contains("stat__value\">42<"));
        assert!(html.contains("stat__hint\">since Monday<"));
    }
}
