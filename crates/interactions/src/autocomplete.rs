//! Ranking of autocomplete choices against what the user typed.

use std::cmp::Reverse;

use crate::command::{Choice, MAX_OPTIONS};

/// Keep the choices that match `query` and sort the best matches first
/// (max. 25, Discord's limit).
///
/// Case does not matter. Exact names come first, then names starting with
/// `query`, names with a word starting with it, names containing it, and last
/// names that contain its letters in order (`"mdr"` finds `"moderation"`).
/// Equal matches keep their order; an empty `query` keeps the first 25.
///
/// ```
/// use cordex_interactions::{Choice, rank_choices};
///
/// let fruits = ["Pineapple", "Banana", "Apple"].map(|f| Choice::string(f, f));
/// let ranked = rank_choices("app", fruits);
/// let names: Vec<&str> = ranked.iter().map(Choice::name).collect();
/// assert_eq!(names, ["Apple", "Pineapple"]);
/// ```
pub fn rank_choices(query: &str, choices: impl IntoIterator<Item = Choice>) -> Vec<Choice> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return choices.into_iter().take(MAX_OPTIONS).collect();
    }
    let mut ranked: Vec<(u32, Choice)> = choices
        .into_iter()
        .filter_map(|choice| score(&query, &choice.name().to_lowercase()).map(|s| (s, choice)))
        .collect();
    ranked.sort_by_key(|(score, _)| Reverse(*score));
    ranked.truncate(MAX_OPTIONS);
    ranked.into_iter().map(|(_, choice)| choice).collect()
}

/// Higher is better, `None` is no match. Both sides are lowercase.
fn score(query: &str, name: &str) -> Option<u32> {
    if name == query {
        return Some(u32::MAX);
    }
    if name.starts_with(query) {
        return Some(3_000);
    }
    if name
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        return Some(2_000);
    }
    if name.contains(query) {
        return Some(1_500);
    }
    // Letters in order; fewer skipped letters in between rank higher.
    let mut wanted = query.chars().peekable();
    let mut gaps = 0_u32;
    let mut started = false;
    for c in name.chars() {
        let Some(next) = wanted.peek() else { break };
        if c == *next {
            wanted.next();
            started = true;
        } else if started {
            gaps += 1;
        }
    }
    wanted
        .peek()
        .is_none()
        .then(|| 1_000_u32.saturating_sub(gaps))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(query: &str, list: &[&str]) -> Vec<String> {
        rank_choices(query, list.iter().map(|n| Choice::string(n, n)))
            .iter()
            .map(|c| c.name().to_owned())
            .collect()
    }

    #[test]
    fn better_matches_come_first() {
        let list = ["Xban", "b-a-n", "Soft Ban", "Banana", "Ban", "Kick"];
        assert_eq!(
            names("BAN", &list),
            ["Ban", "Banana", "Soft Ban", "Xban", "b-a-n"]
        );
        assert_eq!(names("zzz", &list), Vec::<String>::new());
    }

    #[test]
    fn empty_query_keeps_order_and_limit() {
        let list: Vec<String> = (0..40).map(|i| format!("a{i}")).collect();
        let refs: Vec<&str> = list.iter().map(String::as_str).collect();
        assert_eq!(names("", &refs), list[..25]);
        assert_eq!(names("a", &refs).len(), 25);
    }
}
