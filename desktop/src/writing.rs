//! Local writing preferences. Never run on commands, snippets or external requests.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    #[default]
    Original,
    Standard,
    Casual,
    Lowercase,
    Verbatim,
}

pub const STYLES: [(Style, &str); 5] = [
    (Style::Original, "unchanged"),
    (Style::Standard, "sentence"),
    (Style::Casual, "casual"),
    (Style::Lowercase, "lowercase first"),
    (Style::Verbatim, "skip cleanup"),
];

pub fn format(text: &mut String, style: Style) {
    if matches!(style, Style::Original | Style::Verbatim)
        || !text.starts_with(|c: char| c.is_ascii_alphabetic())
        || !text
            .bytes()
            .all(|c| c.is_ascii_alphabetic() || b" ,.'?!".contains(&c))
        || text.trim_end_matches('.').contains('.')
        || text.ends_with("..")
        || text.contains("  ")
    {
        return;
    }
    let stem = text.trim_end_matches('.');
    let last = stem.split_whitespace().last().unwrap_or("");
    if [
        "Mr", "Mrs", "Dr", "Ms", "Prof", "Jr", "Sr", "etc", "vs", "Inc", "St",
    ]
    .iter()
    .any(|a| last.eq_ignore_ascii_case(a))
        || last.len() == 1 && text.ends_with('.')
    {
        return;
    }
    if style == Style::Lowercase {
        let first = text.split_whitespace().next().unwrap();
        if !first[1..].contains(|c: char| c.is_ascii_uppercase()) && first != "I" {
            text[..1].make_ascii_lowercase();
        }
    } else {
        text[..1].make_ascii_uppercase();
    }
    if style == Style::Standard {
        if text.ends_with(|c: char| c.is_ascii_alphabetic()) {
            text.push('.');
        }
    } else if text.ends_with('.') {
        text.pop();
    }
}

// Only a single, explicit correction to a weekday or hour. Leave units,
// negations, competing corrections and free-form replacements untouched.
pub fn correct(text: &str) -> Option<String> {
    let (head, replacement) = [", actually ", ", I mean ", ", sorry, "]
        .iter()
        .find_map(|marker| text.split_once(marker))?;
    let (prefix, old) = head.rsplit_once(' ')?;
    let new = replacement.trim_end_matches(['.', '?', '!']);
    if replacement.len() - new.len() > 1 || prefix.contains(',') {
        return None;
    }
    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let hours = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        "twelve",
    ];
    let is_hour = |w: &str| {
        hours.contains(&w)
            || w.parse::<u8>()
                .is_ok_and(|n| (1..=12).contains(&n) && n.to_string() == w)
    };
    if (prefix.ends_with(" on") && days.contains(&old) && days.contains(&new))
        || (prefix.ends_with(" at") && is_hour(old) && is_hour(new))
    {
        Some(format!("{prefix} {replacement}"))
    } else {
        None
    }
}

/// Offer only one isolated word edit. Never infer phrases, numbers or punctuation.
pub fn correction<'a>(before: &'a str, after: &'a str) -> Option<(&'a str, &'a str)> {
    fn word(s: &str) -> &str {
        s.trim_matches([',', '.', '?', '!'])
    }
    let mut corrected = after.split_whitespace();
    let mut found = None;
    for a in before.split_whitespace() {
        let b = corrected.next()?;
        if a == b {
            continue;
        }
        let pair = (word(a), word(b));
        if found.is_some()
            || pair.0 == pair.1
            || ![pair.0, pair.1].iter().all(|w| {
                (2..=48).contains(&w.chars().count()) && w.chars().all(char::is_alphabetic)
            })
        {
            return None;
        }
        found = Some(pair);
    }
    if corrected.next().is_some() {
        return None;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn style_preserves_literals_and_sentence_marks() {
        for (style, input, expected) in [
            (Style::Standard, "hello there", "Hello there."),
            (Style::Casual, "hello there.", "Hello there"),
            (Style::Lowercase, "Hello there?", "hello there?"),
            (Style::Casual, "Hello!", "Hello!"),
            (Style::Lowercase, "NASA launch.", "NASA launch"),
            (Style::Casual, "See Dr.", "See Dr."),
            (Style::Casual, "Try example.org.", "Try example.org."),
            (Style::Lowercase, "Pay 1.20.", "Pay 1.20."),
            (Style::Standard, "foo_bar", "foo_bar"),
            (Style::Verbatim, "hello", "hello"),
        ] {
            let mut s = input.to_owned();
            for _ in 0..2 {
                format(&mut s, style);
                assert_eq!(s, expected);
            }
        }
    }
    #[test]
    fn isolated_word_only() {
        assert_eq!(
            correction("Ask Boomik.", "Ask Bhoumik."),
            Some(("Boomik", "Bhoumik"))
        );
        for s in ["Call me", "Ask 1234", "Ask a@b", "Ask Ben today", "Ask"] {
            assert_eq!(correction("Ask Boomik.", s), None);
        }
    }

    #[test]
    fn narrow_corrections() {
        assert_eq!(
            correct("Meet at two, actually three.").as_deref(),
            Some("Meet at three.")
        );
        assert_eq!(
            correct("Meet on Tuesday, I mean Friday?").as_deref(),
            Some("Meet on Friday?")
        );
        for t in [
            "Actually, I disagree.",
            "Pay 500, actually 600.",
            "Meet at 2, actually 3 pm.",
            "Meet at 2, actually 3, actually 4.",
            "Meet at 2, actually not 3.",
        ] {
            assert_eq!(correct(t), None);
        }
    }
}
