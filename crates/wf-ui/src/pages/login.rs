//! The gate: the cover of the issue. Before any session exists this page is
//! the whole product the visitor sees — the masthead of the paper, and the
//! one thing to do. `/login` is a returning sign-in; `/setup` creates the
//! first account and closes the instance to everyone else.
//!
//! The gate carries no app chrome: no rail, no bottom bar, no toast region —
//! there is nowhere else to go yet. It keeps the strict CSP (no inline
//! script, no inline style) and loads the runtime for the theme control and
//! a small island that wires the form's human details: the shown password,
//! the caps-lock line, the first-empty-field focus, and the repeat-password
//! check on first run. Neither form carries a CSRF token: no session exists
//! yet to double-submit one.

use maud::{DOCTYPE, Markup, html};

use crate::assets;
use crate::components::Button;
use crate::theme::ThemePref;

/// Which form the gate shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Sign in to an account that exists.
    Login,
    /// Create the first account.
    Setup,
}

impl Gate {
    /// The form's destination.
    #[must_use]
    pub const fn action(self) -> &'static str {
        match self {
            Gate::Login => "/login",
            Gate::Setup => "/setup",
        }
    }

    /// The heading above the form.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Gate::Login => "Sign in",
            Gate::Setup => "Create the account",
        }
    }

    /// The one sentence under the heading. First run says what is about to
    /// happen; a returning sign-in is the same page with less words.
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Gate::Login => "The current issue is waiting.",
            Gate::Setup => {
                "This creates the first account of the instance and \
                            closes it to everyone else."
            }
        }
    }

    /// The submit button.
    #[must_use]
    pub const fn button(self) -> &'static str {
        match self {
            Gate::Login => "Sign in",
            Gate::Setup => "Create the account",
        }
    }

    /// `<title>` before the site name (the name is composed once, here).
    #[must_use]
    pub const fn title(self) -> &'static str {
        self.heading()
    }
}

/// One password field of the form.
struct PasswordField {
    /// Input id.
    id: &'static str,
    /// Field name.
    name: &'static str,
    /// Label text.
    label: &'static str,
    /// Whether the island checks this field against the first password.
    repeat: bool,
}

/// The fields one gate asks for: a returning sign-in has one password,
/// first run asks for it twice.
#[must_use]
const fn passwords(gate: Gate) -> &'static [PasswordField] {
    match gate {
        Gate::Login => &[PasswordField {
            id: "gate-password",
            name: "password",
            label: "Password",
            repeat: false,
        }],
        Gate::Setup => &[
            PasswordField {
                id: "gate-password",
                name: "password",
                label: "Password",
                repeat: false,
            },
            PasswordField {
                id: "gate-password-repeat",
                name: "password_repeat",
                label: "Repeat password",
                repeat: true,
            },
        ],
    }
}

/// The gate page, complete document. `username` refills the account field
/// after a refused attempt (never the password); `error` is announced in the
/// slot above the form, which holds its height either way. `preview` puts up
/// the demonstration strip the styleguide previews carry.
#[must_use]
pub fn gate_shell(
    theme: ThemePref,
    gate: Gate,
    username: &str,
    error: Option<&str>,
    preview: bool,
) -> Markup {
    let title = format!("{} · {}", gate.title(), crate::SITE_NAME);
    html! {
        (DOCTYPE)
        html lang="en" data-theme=[theme.data_theme_attr()] {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) }
                meta name="description"
                    content="Sign in to webfictionpoller — the current issue of everything you follow.";
                meta name="theme-color" content=(theme.resolved_for_chrome().chrome_color());
                meta property="og:site_name" content=(crate::SITE_NAME);
                meta property="og:title" content=(title);
                meta property="og:type" content="website";
                link rel="icon" href="/assets/icons/favicon.svg" type="image/svg+xml";
                (gate_assets())
            }
            body {
                a.skip-link href="#main" { "Skip to the form" }
                @if preview {
                    div.preview-note {
                        span { "Demonstration data — this page signs nobody in." }
                    }
                }
                main.cover id="main" {
                    div.cover__issue {
                        header {
                            h1.cover__wordmark { (crate::SITE_NAME) }
                            div.cover__rule aria-hidden="true" {}
                        }
                        h2.gate__heading { (gate.heading()) }
                        p.gate__hint { (gate.hint()) }
                        div.gate__slot data-gate-slot {
                            @if let Some(error) = error {
                                (crate::components::Notice::new(
                                    crate::components::NoticeTone::Failure,
                                    error,
                                )
                                .role("alert"))
                            }
                        }
                        div data-island-target="gate" { (gate_form(gate, username)) }
                        footer.cover__foot {
                            (theme_control(theme))
                        }
                    }
                }
            }
        }
    }
}

/// The form itself: the account, the password (twice on first run), the
/// submit. Plain controls only, so the password manager is never fought.
#[must_use]
fn gate_form(gate: Gate, username: &str) -> Markup {
    html! {
        form.gate__form method="post" action=(gate.action())
            data-gate-form data-gate-kind=(match gate {
                Gate::Login => "login",
                Gate::Setup => "setup",
            })
        {
            div.gate__field {
                label.gate__label for="gate-username" { "Account" }
                input.input id="gate-username" name="username" type="text"
                    autocomplete="username" autocapitalize="none"
                    spellcheck="false" enterkeyhint="next" required
                    value=[(!username.is_empty()).then_some(username)];
            }
            @for field in passwords(gate) {
                div.gate__field {
                    div.gate__labelrow {
                        label.gate__label for=(field.id) { (field.label) }
                        (show_toggle(field.id))
                    }
                    input.input id=(field.id) name=(field.name)
                        type="password" autocomplete=(match gate {
                            Gate::Login => "current-password",
                            Gate::Setup => "new-password",
                        })
                        required minlength=[setup_minlength(gate)]
                        autocapitalize="none" spellcheck="false"
                        enterkeyhint=(if field.repeat || gate == Gate::Login {
                            "go"
                        } else {
                            "next"
                        });
                    p.gate__caps data-gate-caps=(field.id) aria-live="polite" {
                        "Caps Lock is on."
                    }
                }
            }
            (Button::primary(gate.button()).submit())
        }
    }
}

/// `minlength` only where two passwords are compared: the server rule is
/// "at least 8 characters", and first run is where it saves a round trip.
#[must_use]
const fn setup_minlength(gate: Gate) -> Option<&'static str> {
    match gate {
        Gate::Setup => Some("8"),
        Gate::Login => None,
    }
}

/// The show/hide control of one password field: a plain button beside the
/// label, never a control inside the input.
#[must_use]
fn show_toggle(id: &'static str) -> Markup {
    html! {
        button.btn.btn--quiet.btn--sm type="button"
            data-gate-show=(id) aria-pressed="false" aria-controls=(id)
        {
            "Show"
        }
    }
}

/// The rendition control, remembered in the `wf_theme` cookie the server
/// reads on the next render (there is no session yet to keep it in).
#[must_use]
fn theme_control(pref: ThemePref) -> Markup {
    let pressed = |choice: &str| -> bool {
        match pref {
            ThemePref::Auto => choice == "auto",
            ThemePref::Fixed(theme) => choice == theme.as_str(),
        }
    };
    html! {
        div.theme-row role="group" aria-label="Rendition" {
            (Button::quiet("Auto").theme_choice("auto").pressed(pressed("auto")))
            (Button::quiet("Night").theme_choice("night").pressed(pressed("night")))
            (Button::quiet("Day").theme_choice("day").pressed(pressed("day")))
        }
    }
}

/// The runtime and the gate island, with their integrity attributes; both
/// are external files, so the page stays CSP-clean.
#[must_use]
fn gate_assets() -> Markup {
    let js = assets::js_url();
    let css = assets::css_url();
    let island = assets::asset_url("gate.js");
    html! {
        link rel="stylesheet" href=(css) integrity=[assets::css_integrity()] crossorigin="anonymous";
        link rel="preload" href=(js) as="script" crossorigin="anonymous";
        link rel="preload" href=(assets::asset_url("fonts/archivo-var-latin.woff2").unwrap_or_default())
            as="font" type="font/woff2" crossorigin;
        link rel="preload" href=(assets::asset_url("fonts/archivo-black-latin.woff2").unwrap_or_default())
            as="font" type="font/woff2" crossorigin;
        script defer src=(js) integrity=[assets::js_integrity()] {}
        @if let Some(url) = island {
            script defer src=(url) {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn login() -> String {
        gate_shell(
            ThemePref::from_cookie_header(None),
            Gate::Login,
            "",
            None,
            false,
        )
        .into_string()
    }

    fn setup() -> String {
        gate_shell(
            ThemePref::from_cookie_header(None),
            Gate::Setup,
            "",
            None,
            false,
        )
        .into_string()
    }

    #[test]
    fn the_forms_post_where_they_say() {
        let login = login();
        assert!(
            login.contains("method=\"post\" action=\"/login\""),
            "{login}"
        );
        assert!(
            login.contains("type=\"password\" autocomplete=\"current-password\""),
            "{login}"
        );
        assert!(login.contains("type=\"submit\""));

        let setup = setup();
        assert!(setup.contains("action=\"/setup\""), "{setup}");
        assert_eq!(
            setup.matches("autocomplete=\"new-password\"").count(),
            2,
            "both password fields are new-password"
        );
    }

    #[test]
    fn a_refused_attempt_refills_the_account_only() {
        let page = gate_shell(
            ThemePref::from_cookie_header(None),
            Gate::Login,
            "qed",
            Some("invalid credentials"),
            false,
        )
        .into_string();
        assert!(page.contains("value=\"qed\""), "{page}");
        assert_eq!(
            page.matches("value=\"").count(),
            1,
            "only the account is refilled"
        );
        assert!(page.contains("role=\"alert\""), "{page}");
        assert!(page.contains("invalid credentials"), "{page}");
        assert!(
            !page.contains("value=\"invalid"),
            "the error is not a value"
        );
    }

    /// The name is said once in `<title>`: the page's own heading and the
    /// site name, not the site name twice.
    #[test]
    fn the_title_says_the_name_once() {
        let page = login();
        assert!(
            page.contains("<title>Sign in · webfictionpoller</title>"),
            "{page}"
        );
        assert!(
            !page.contains("webfictionpoller · webfictionpoller"),
            "{page}"
        );
    }

    #[test]
    fn the_cover_has_no_app_chrome() {
        let page = login();
        assert!(!page.contains("class=\"rail\""), "no rail: {page}");
        assert!(!page.contains("bottombar"), "no bottom bar: {page}");
        assert!(!page.contains("toast-region"), "no toast region: {page}");
        assert!(page.contains("class=\"cover__wordmark\""));
        assert!(page.contains("masthead__rule") || page.contains("cover__rule"));
        assert!(page.contains("aria-label=\"Rendition\""), "{page}");
        assert!(page.contains("data-theme-choice=\"night\""));
    }

    /// The alert slot holds its height so a refusal does not move the form.
    #[test]
    fn the_alert_slot_holds_its_height() {
        let clean = login();
        assert!(
            clean.contains("class=\"gate__slot\" data-gate-slot"),
            "{clean}"
        );
        let refused = gate_shell(
            ThemePref::from_cookie_header(None),
            Gate::Login,
            "",
            Some("invalid credentials"),
            true,
        )
        .into_string();
        assert!(refused.contains("gate__slot"), "{refused}");
    }

    #[test]
    fn setup_asks_for_the_password_twice_and_bounds_it() {
        let setup = setup();
        assert!(setup.contains("id=\"gate-password\""), "{setup}");
        assert!(setup.contains("id=\"gate-password-repeat\""), "{setup}");
        assert_eq!(setup.matches("minlength=\"8\"").count(), 2, "{setup}");
        assert!(setup.contains("data-gate-kind=\"setup\""), "{setup}");
        assert!(setup.contains("Repeat password"), "{setup}");
        // The one sentence about what is about to happen.
        assert!(setup.contains("closes it to everyone else"), "{setup}");

        let login = login();
        assert!(!login.contains("gate-password-repeat"), "{login}");
        assert!(!login.contains("minlength="), "{login}");
    }

    #[test]
    fn every_password_field_can_be_shown_and_noticed() {
        for page in [login(), setup()] {
            assert!(page.contains("data-gate-show=\"gate-password\""), "{page}");
            assert!(page.contains("aria-pressed=\"false\""), "{page}");
            assert!(page.contains("data-gate-caps=\"gate-password\""), "{page}");
        }
        let setup = setup();
        assert!(
            setup.contains("data-gate-show=\"gate-password-repeat\""),
            "{setup}"
        );
    }

    #[test]
    fn the_page_is_csp_clean() {
        let page = login();
        assert!(!page.contains("style=\""), "no inline styles: {page}");
        for tag in page.split("<script").skip(1) {
            let attrs = tag.split('>').next().unwrap_or("");
            let is_external = attrs.contains("src=\"");
            assert!(is_external, "script tag must be external: <script{attrs}");
        }
        assert!(page.contains("integrity="), "{page}");
        assert!(page.contains("autocomplete=\"username\""));
        assert!(page.contains("enterkeyhint="), "{page}");
    }

    #[test]
    fn the_theme_is_carried_in_the_attribute_and_the_control() {
        let night = gate_shell(
            ThemePref::Fixed(crate::theme::Theme::Night),
            Gate::Login,
            "",
            None,
            false,
        )
        .into_string();
        assert!(night.contains("data-theme=\"night\""), "{night}");
        let day = gate_shell(
            ThemePref::Fixed(crate::theme::Theme::Day),
            Gate::Login,
            "",
            None,
            false,
        )
        .into_string();
        assert!(day.contains("data-theme=\"day\""), "{day}");
        // The Day control is the pressed one: its button carries both the
        // choice and the state.
        for chunk in day.split("<button").skip(1) {
            if chunk.contains("data-theme-choice=\"day\"") {
                assert!(chunk.contains("aria-pressed=\"true\""), "{chunk}");
            } else if chunk.contains("data-theme-choice=") {
                assert!(!chunk.contains("aria-pressed=\"true\""), "{chunk}");
            }
        }
    }
}
