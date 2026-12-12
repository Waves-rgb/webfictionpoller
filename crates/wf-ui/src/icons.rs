//! Icon set: lucide icons (ISC licence, `assets/icons/LICENSE-Lucide-ISC.txt`)
//! transformed at build time to size via the `.ic` class and inherit
//! `currentColor`. The files are embedded straight from the committed asset
//! directory, so server-rendered markup needs no runtime lookup.

use maud::{Markup, PreEscaped, Render, html};

use crate::assets;

/// Every icon the server templates may reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Activity,
    Alert,
    ArrowRight,
    Bookmark,
    BookMarked,
    BookOpen,
    Check,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    ChevronsLeft,
    CircleCheck,
    CircleX,
    Clock,
    CloudDownload,
    Compass,
    Download,
    Ellipsis,
    ExternalLink,
    Eye,
    Feather,
    FileText,
    Filter,
    FolderOpen,
    Gauge,
    Grid,
    HardDrive,
    History,
    Images,
    Inbox,
    Info,
    Key,
    Library,
    List,
    Loader,
    LogOut,
    Menu,
    Moon,
    Palette,
    PanelLeft,
    Play,
    Plus,
    Refresh,
    Rss,
    Search,
    Settings,
    Shield,
    Sliders,
    Sparkles,
    Star,
    Sun,
    Tag,
    Trash,
    Undo,
    User,
    WifiOff,
    X,
}

impl Icon {
    /// File stem in `assets/icons/` and the `data-icon` attribute value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Icon::Activity => "activity",
            Icon::Alert => "triangle-alert",
            Icon::ArrowRight => "arrow-right",
            Icon::Bookmark => "bookmark",
            Icon::BookMarked => "book-marked",
            Icon::BookOpen => "book-open",
            Icon::Check => "check",
            Icon::ChevronDown => "chevron-down",
            Icon::ChevronLeft => "chevron-left",
            Icon::ChevronRight => "chevron-right",
            Icon::ChevronsLeft => "chevrons-left",
            Icon::CircleCheck => "circle-check",
            Icon::CircleX => "circle-x",
            Icon::Clock => "clock",
            Icon::CloudDownload => "cloud-download",
            Icon::Compass => "compass",
            Icon::Download => "download",
            Icon::Ellipsis => "ellipsis",
            Icon::ExternalLink => "external-link",
            Icon::Eye => "eye",
            Icon::Feather => "feather",
            Icon::FileText => "file-text",
            Icon::Filter => "filter",
            Icon::FolderOpen => "folder-open",
            Icon::Gauge => "gauge",
            Icon::Grid => "layout-grid",
            Icon::HardDrive => "hard-drive",
            Icon::History => "history",
            Icon::Images => "images",
            Icon::Inbox => "inbox",
            Icon::Info => "info",
            Icon::Key => "key-round",
            Icon::Library => "library",
            Icon::List => "list",
            Icon::Loader => "loader-circle",
            Icon::LogOut => "log-out",
            Icon::Menu => "menu",
            Icon::Moon => "moon",
            Icon::Palette => "palette",
            Icon::PanelLeft => "panels-top-left",
            Icon::Play => "play",
            Icon::Plus => "plus",
            Icon::Refresh => "refresh-cw",
            Icon::Rss => "rss",
            Icon::Search => "search",
            Icon::Settings => "settings",
            Icon::Shield => "shield-check",
            Icon::Sliders => "sliders-horizontal",
            Icon::Sparkles => "sparkles",
            Icon::Star => "star",
            Icon::Sun => "sun",
            Icon::Tag => "tag",
            Icon::Trash => "trash-2",
            Icon::Undo => "undo-2",
            Icon::User => "user",
            Icon::WifiOff => "wifi-off",
            Icon::X => "x",
        }
    }

    /// Inline `<svg>` markup for the icon, CSS-sized via `.ic`.
    #[must_use]
    pub fn svg(self) -> Markup {
        let Some(asset) = assets::asset_path(&format!("icons/{}.svg", self.as_str())) else {
            return html! {};
        };
        let Ok(svg) = std::str::from_utf8(asset.bytes) else {
            return html! {};
        };
        html! { (PreEscaped(svg)) }
    }
}

impl Render for Icon {
    fn render(&self) -> Markup {
        self.svg()
    }
}

/// Icons only exist for names the build vendored; this test pins every
/// variant to a real file.
#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Icon] = &[
        Icon::Activity,
        Icon::Alert,
        Icon::ArrowRight,
        Icon::Bookmark,
        Icon::BookMarked,
        Icon::BookOpen,
        Icon::Check,
        Icon::ChevronDown,
        Icon::ChevronLeft,
        Icon::ChevronRight,
        Icon::ChevronsLeft,
        Icon::CircleCheck,
        Icon::CircleX,
        Icon::Clock,
        Icon::CloudDownload,
        Icon::Compass,
        Icon::Download,
        Icon::Ellipsis,
        Icon::ExternalLink,
        Icon::Eye,
        Icon::Feather,
        Icon::FileText,
        Icon::Filter,
        Icon::FolderOpen,
        Icon::Gauge,
        Icon::Grid,
        Icon::HardDrive,
        Icon::History,
        Icon::Images,
        Icon::Inbox,
        Icon::Info,
        Icon::Key,
        Icon::Library,
        Icon::List,
        Icon::Loader,
        Icon::LogOut,
        Icon::Menu,
        Icon::Moon,
        Icon::Palette,
        Icon::PanelLeft,
        Icon::Play,
        Icon::Plus,
        Icon::Refresh,
        Icon::Rss,
        Icon::Search,
        Icon::Settings,
        Icon::Shield,
        Icon::Sliders,
        Icon::Sparkles,
        Icon::Star,
        Icon::Sun,
        Icon::Tag,
        Icon::Trash,
        Icon::Undo,
        Icon::User,
        Icon::WifiOff,
        Icon::X,
    ];

    #[test]
    fn every_icon_renders_svg() {
        for icon in ALL {
            let markup = icon.svg();
            let html = markup.into_string();
            assert!(html.starts_with("<svg"), "{icon:?} rendered {html}");
            assert!(html.contains("class=\"ic\""), "{icon:?} missing .ic class");
        }
    }

    #[test]
    fn render_trait_splices_inline() {
        let markup = html! { span { (Icon::Check) } };
        let html = markup.into_string();
        assert!(
            html.contains("<svg"),
            "Render splicing lost the svg: {html}"
        );
    }
}
