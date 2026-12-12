//! The gate: the sign-in page and the first-run page that creates the
//! owner's account. Both post to the page route that does the work; neither
//! carries a CSRF token, because no session exists yet to double-submit one.
//!
//! Interim in the shell it uses: the designed gate is a later surface. What
//! is here keeps to the type ramp, the input and the button, so it reads as
//! the same paper.

use maud::{Markup, html};

use crate::SITE_NAME;
use crate::components::{Button, Notice, NoticeTone};
use crate::shell::{Shell, layout};
use crate::theme::ThemePref;

/// Which form the gate shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Sign in to an account that exists.
    Login,
    /// Create the first account.
    Setup,
}

/// The gate page. `error` is shown above the form; `username` refills the
/// account field after a refused attempt (never the password).
#[must_use]
pub fn gate_shell(theme: ThemePref, gate: Gate, username: &str, error: Option<&str>) -> Markup {
    let (title, heading, hint, action, button, autocomplete) = match gate {
        Gate::Login => (
            "Sign in",
            "Sign in",
            "The current issue is waiting.",
            "/login",
            "Sign in",
            "current-password",
        ),
        Gate::Setup => (
            "Create the account",
            "One account, yours",
            "Set the password of the only account this instance will have.",
            "/setup",
            "Create the account",
            "new-password",
        ),
    };
    let content = html! {
        main.gate {
            h1.gate__title { (heading) }
            p.gate__hint { (hint) }
            @if let Some(error) = error {
                (Notice::new(NoticeTone::Failure, error).role("alert"))
            }
            form.gate__form method="post" action=(action) {
                label.gate__label for="gate-username" { "Account" }
                input.input id="gate-username" name="username" type="text"
                    autocomplete="username" required autocapitalize="none" spellcheck="false"
                    value=[(!username.is_empty()).then_some(username)];
                label.gate__label for="gate-password" { "Password" }
                input.input id="gate-password" name="password" type="password"
                    autocomplete=(autocomplete) required;
                (Button::primary(button).submit())
            }
        }
    };
    layout(Shell {
        theme,
        ..Shell::basic(&format!("{title} · {SITE_NAME}"), None, content)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_forms_post_where_they_say() {
        let login =
            gate_shell(ThemePref::from_cookie_header(None), Gate::Login, "", None).into_string();
        assert!(login.contains("method=\"post\" action=\"/login\""));
        assert!(login.contains("type=\"password\" autocomplete=\"current-password\""));
        assert!(login.contains("type=\"submit\""));

        let setup =
            gate_shell(ThemePref::from_cookie_header(None), Gate::Setup, "", None).into_string();
        assert!(setup.contains("action=\"/setup\""));
        assert!(setup.contains("autocomplete=\"new-password\""));
    }

    #[test]
    fn a_refused_attempt_refills_the_account_only() {
        let page = gate_shell(
            ThemePref::from_cookie_header(None),
            Gate::Login,
            "qed",
            Some("no such account"),
        )
        .into_string();
        assert!(page.contains("value=\"qed\""));
        assert_eq!(
            page.matches("value=\"").count(),
            1,
            "only the account is refilled"
        );
        assert!(page.contains("role=\"alert\""));
        assert!(page.contains("no such account"));
    }
}
