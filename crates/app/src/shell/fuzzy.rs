//! Fuzzy matching shared by the searchable lists.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};

struct Item<'a>(usize, &'a str);

impl AsRef<str> for Item<'_> {
    fn as_ref(&self) -> &str {
        self.1
    }
}

/// Indices of the texts matching `query`, each with its score, best first (on equal score, in
/// the given order).
pub fn matches(query: &str, texts: &[&str]) -> Vec<(usize, u32)> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = Pattern::parse(query.trim(), CaseMatching::Ignore, Normalization::Smart);
    let items = texts.iter().enumerate().map(|(i, text)| Item(i, text));
    let mut scored: Vec<(usize, u32)> = pattern.match_list(items, &mut matcher).into_iter().map(|(item, score)| (item.0, score)).collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    scored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_match_first_then_the_given_order() {
        let order = |q: &str| matches(q, &["shop-web", "web", "api", "web"]).into_iter().map(|(i, _)| i).collect::<Vec<_>>();
        let web = order("web");
        assert_eq!(web.len(), 3);
        assert!(web.iter().position(|&i| i == 1) < web.iter().position(|&i| i == 3), "{web:?}");
        assert_eq!(order(" AP "), [2]);
        assert!(order("zz").is_empty());
    }
}
