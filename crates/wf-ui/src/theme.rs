//! Theme preference handling.
//!
//! The server reads the `wf_theme` cookie and stamps
//! `<html data-theme="…">`; when the visitor never chose, no attribute is
//! rendered and the stylesheet's `prefers-color-scheme` fallback decides
//! (dark by design, light on light OS settings). The island runtime's
//! `setTheme()` writes the same cookie and toggles the attribute live.

/// The four designed themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Theme {
    /// Default: near-black, cool cast.
    Dark,
    /// Paper-white for bright environments.
    Light,
    /// Warm cream for long prose sessions.
    Sepia,
    /// Pure black for OLED panels.
    Oled,
}

impl Theme {
    /// Canonical value stored in the cookie and `data-theme` attribute.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Theme::Dark => "dark",
            Theme::Light => "light",
            Theme::Sepia => "sepia",
            Theme::Oled => "oled",
        }
    }

    /// Parses a cookie/attribute value; unknown values fall back to dark.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "light" => Theme::Light,
            "sepia" => Theme::Sepia,
            "oled" => Theme::Oled,
            _ => Theme::Dark,
        }
    }

    /// Approximate `theme-color`/`background-color` for PWA chrome, per
    /// theme (matches the token palette in `ui/src/app.css`).
    #[must_use]
    pub const fn chrome_color(self) -> &'static str {
        match self {
            Theme::Dark => "#131418",
            Theme::Light => "#f8f8fa",
            Theme::Sepia => "#eddfc8",
            Theme::Oled => "#000000",
        }
    }
}

impl std::fmt::Display for Theme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The visitor's theme preference: an explicit theme or "follow the OS".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemePref {
    /// No choice recorded — CSS `prefers-color-scheme` decides.
    Auto,
    /// An explicit choice.
    Fixed(Theme),
}

impl ThemePref {
    /// Name of the preference cookie.
    pub const COOKIE: &'static str = "wf_theme";

    /// Reads the preference out of a raw `Cookie` header value.
    #[must_use]
    pub fn from_cookie_header(header: Option<&str>) -> Self {
        let Some(header) = header else {
            return ThemePref::Auto;
        };
        for pair in header.split(';') {
            let pair = pair.trim();
            if let Some(value) = pair
                .strip_prefix(Self::COOKIE)
                .and_then(|rest| rest.strip_prefix('='))
            {
                return Self::from_value(value);
            }
        }
        ThemePref::Auto
    }

    /// Reads the preference from a bare cookie value (e.g. already parsed).
    #[must_use]
    pub fn from_value(value: &str) -> Self {
        match value.trim() {
            "auto" | "" => ThemePref::Auto,
            other => ThemePref::Fixed(Theme::parse(other)),
        }
    }

    /// The `data-theme` attribute value for `<html>`; `None` for [`ThemePref::Auto`]
    /// (the CSS fallback applies).
    #[must_use]
    pub const fn data_theme_attr(self) -> Option<&'static str> {
        match self {
            ThemePref::Auto => None,
            ThemePref::Fixed(theme) => Some(theme.as_str()),
        }
    }

    /// The concrete theme used for `theme-color` hints.
    #[must_use]
    pub const fn resolved_for_chrome(self) -> Theme {
        match self {
            ThemePref::Auto => Theme::Dark,
            ThemePref::Fixed(theme) => theme,
        }
    }

    /// `Set-Cookie` header value persisting this preference for a year.
    #[must_use]
    pub fn set_cookie_value(self) -> String {
        let value = match self {
            ThemePref::Auto => "auto",
            ThemePref::Fixed(theme) => theme.as_str(),
        };
        format!(
            "{}={}; Path=/; Max-Age=31536000; SameSite=Lax",
            Self::COOKIE,
            value
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cookie_headers() {
        assert_eq!(
            ThemePref::from_cookie_header(Some("session=abc; wf_theme=sepia; other=1")),
            ThemePref::Fixed(Theme::Sepia)
        );
        assert_eq!(
            ThemePref::from_cookie_header(Some("wf_theme=oled")),
            ThemePref::Fixed(Theme::Oled)
        );
        assert_eq!(
            ThemePref::from_cookie_header(Some("wf_theme=auto")),
            ThemePref::Auto
        );
        assert_eq!(ThemePref::from_cookie_header(Some("a=b")), ThemePref::Auto);
        assert_eq!(ThemePref::from_cookie_header(None), ThemePref::Auto);
    }

    #[test]
    fn unknown_values_fall_back_to_dark() {
        assert_eq!(Theme::parse("neon"), Theme::Dark);
        assert_eq!(Theme::parse("dark"), Theme::Dark);
    }

    #[test]
    fn auto_renders_no_attribute() {
        assert_eq!(ThemePref::Auto.data_theme_attr(), None);
        assert_eq!(
            ThemePref::Fixed(Theme::Light).data_theme_attr(),
            Some("light")
        );
    }

    #[test]
    fn set_cookie_shape() {
        assert_eq!(
            ThemePref::Fixed(Theme::Dark).set_cookie_value(),
            "wf_theme=dark; Path=/; Max-Age=31536000; SameSite=Lax"
        );
    }
}
