//! Title and author normalisation: the one matching rule every crate uses.
//!
//! Two sources describe the same work with different strings ("The Wandering
//! Inn", "the wandering inn!", "Ｔｈｅ Ｗａｎｄｅｒｉｎｇ Ｉｎｎ", "Wandering Inn"). Merging,
//! linking and tracking all compare [`normalise_title`] outputs, so the rule
//! lives here, is public, and has no hidden dependencies.

use unicode_normalization::UnicodeNormalization;

/// Normalises a title for comparison.
///
/// The rule (ARCHITECTURE.md §9): Unicode compatibility decomposition (NFKD, which
/// also folds full-width characters and ligatures), combining marks stripped
/// (so accents fold: `é` → `e`), lowercased, punctuation and symbols removed,
/// whitespace runs collapsed to one space, and one leading English article
/// (`the`, `a`, `an`) removed. CJK characters and digits are kept.
///
/// ```text
/// "The Wandering Inn!"      → "wandering inn"
/// "Ｗａｎｄｅｒｉｎｇ Ｉｎｎ"          → "wandering inn"
/// "L'Atelier de l'Épée"     → "latelier de lepee"
/// "Re:Zero kara…"           → "rezero kara…"
/// ```
#[must_use]
pub fn normalise_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut at_space = true; // trims leading space
    for c in title.nfkd() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            at_space = false;
        } else if c.is_whitespace() && !at_space {
            out.push(' ');
            at_space = true;
        }
        // Everything else — punctuation, symbols, combining marks — is dropped.
    }
    let trimmed = out.trim_end();
    for article in ["the ", "a ", "an "] {
        if let Some(rest) = trimmed.strip_prefix(article)
            && !rest.is_empty()
        {
            return rest.to_string();
        }
    }
    trimmed.to_string()
}

/// Extracts the most surname-like token of an author name, lowercased.
///
/// Handles the shapes metasearch actually sees: "Kamome Shirahama"
/// (given-name-first, take the last token), "SHIRAHAMA Kamome"
/// (all-caps family name first, as manga sites print it), "Shirahama, Kamome"
/// (`Last, First`), and single-token names. Returns `None` for empty input.
///
/// Two names are the same author for merge-gating purposes when their
/// [`author_surname`] outputs are equal.
#[must_use]
pub fn author_surname(author: &str) -> Option<String> {
    let trimmed = author.trim();
    if trimmed.is_empty() {
        return None;
    }
    // "Last, First" → everything before the comma.
    let main = trimmed
        .split_once(',')
        .map_or(trimmed, |(before, _)| before);
    let tokens: Vec<&str> = main.split_whitespace().collect();
    let surname = match tokens.as_slice() {
        [] => return None,
        [only] => *only,
        [first, rest @ ..] => {
            // "SHIRAHAMA Kamome": a fully-capitalised first token next to a
            // non-capitalised one is the family name (manga-style ordering).
            if is_all_caps(first) && rest.iter().any(|t| !is_all_caps(t)) {
                first
            } else {
                rest.last()?
            }
        }
    };
    Some(surname.to_lowercase())
}

/// Every letter of `token` is uppercase (ignoring non-letters).
fn is_all_caps(token: &str) -> bool {
    let letters: Vec<char> = token.chars().filter(|c| c.is_alphabetic()).collect();
    !letters.is_empty() && letters.iter().all(|c| c.is_uppercase())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn articles_punctuation_and_case() {
        assert_eq!(normalise_title("The Wandering Inn"), "wandering inn");
        assert_eq!(normalise_title("the wandering inn!"), "wandering inn");
        assert_eq!(normalise_title("A Quiet Year"), "quiet year");
        assert_eq!(normalise_title("An Ensemble of Nerds"), "ensemble of nerds");
        // An article is only stripped when something remains.
        assert_eq!(normalise_title("The"), "the");
        // Only one article.
        assert_eq!(normalise_title("A The B"), "the b");
    }

    #[test]
    fn punctuation_is_stripped_not_replaced() {
        assert_eq!(normalise_title("Re:Zero"), "rezero");
        assert_eq!(normalise_title("Mother of Learning"), "mother of learning");
        assert_eq!(normalise_title("don't stop"), "dont stop");
        assert_eq!(normalise_title("Overlord -- Volume 2"), "overlord volume 2");
    }

    #[test]
    fn accents_and_fullwidth_fold() {
        assert_eq!(normalise_title("L'Atelier de l'Épée"), "latelier de lepee");
        assert_eq!(
            normalise_title("Ｗｉｔｃｈ Ｈａｔ Ａｔｅｌｉｅｒ"),
            normalise_title("Witch Hat Atelier")
        );
        assert_eq!(normalise_title("ﬁction"), "fiction");
        // CJK survives (compatibility forms fold, han stays).
        assert_eq!(normalise_title("魔法帽"), "魔法帽");
        assert_eq!(
            normalise_title("魔法帽のアトリエ"),
            normalise_title("魔法帽のアトリエ!")
        );
    }

    #[test]
    fn empty_and_whitespace() {
        assert_eq!(normalise_title(""), "");
        assert_eq!(normalise_title("   "), "");
        assert_eq!(normalise_title("!!!"), "");
    }

    #[test]
    fn surnames() {
        assert_eq!(author_surname("Kamome Shirahama"), Some("shirahama".into()));
        // Manga sites print the family name first, in caps.
        assert_eq!(author_surname("SHIRAHAMA Kamome"), Some("shirahama".into()));
        assert_eq!(
            author_surname("Shirahama, Kamome"),
            Some("shirahama".into())
        );
        assert_eq!(author_surname("nobody103"), Some("nobody103".into()));
        assert_eq!(author_surname("  "), None);
        assert_eq!(author_surname(""), None);
        // An all-caps single author is kept as-is.
        assert_eq!(author_surname("NOBODY"), Some("nobody".into()));
    }
}
