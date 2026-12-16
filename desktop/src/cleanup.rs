//! Conservative English cleanup. Only ordinary single-line prose is eligible.
pub(crate) fn clean(text: &str, fillers: bool, restarts: bool) -> String {
    if (!fillers && !restarts)
        || !text
            .chars()
            .all(|c| c.is_ascii_alphabetic() || " ,.!?'".contains(c))
        || text.split_whitespace().any(|w| {
            let w = w.trim_matches([',', '.', '?', '!']);
            w.eq_ignore_ascii_case("huh")
                || w.eq_ignore_ascii_case("word")
                || w.contains('.')
                || w.starts_with('\'')
                || w.ends_with('\'')
        })
    {
        return text.into();
    }

    let mut kept: Vec<&str> = Vec::new();
    let mut changed = false;
    for word in text.split_whitespace() {
        if fillers
            && ["um", "umm", "uh", "uhh"]
                .iter()
                .any(|f| word.trim_end_matches(',').eq_ignore_ascii_case(f))
        {
            if let Some(prev) = kept.last_mut() {
                // Remove the comma that introduced a parenthetical filler.
                if word.ends_with(',') && prev.ends_with(',') {
                    *prev = prev.trim_end_matches(',');
                }
            }
            changed = true;
            continue;
        }
        kept.push(word);
        if restarts {
            for n in (1..=4.min(kept.len() / 2)).rev() {
                let end = kept.len();
                let a = &kept[end - 2 * n..end - n];
                let b = &kept[end - n..];
                // Limit removal to common false starts, never arbitrary repeated words.
                let starter = match n {
                    1 => a[0] == "I",
                    _ => [
                        "can you",
                        "could you",
                        "we need",
                        "i think",
                        "i want",
                        "i was",
                        "we should",
                    ]
                    .iter()
                    .any(|p| {
                        let (first, second) = p.split_once(' ').unwrap();
                        a[0].eq_ignore_ascii_case(first) && a[1].eq_ignore_ascii_case(second)
                    }),
                };
                if starter
                    && a.iter().zip(b).all(|(x, y)| {
                        x.bytes().all(|c| c.is_ascii_alphabetic()) && x.eq_ignore_ascii_case(y)
                    })
                {
                    kept.truncate(end - n);
                    changed = true;
                    break;
                }
            }
        }
    }
    if !changed || kept.is_empty() {
        return text.into();
    }
    let mut out = kept.join(" ");
    if text.starts_with(|c: char| c.is_ascii_uppercase()) {
        out[..1].make_ascii_uppercase();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_false_starts_and_fillers() {
        for (input, want) in [
            ("Um, I think we should leave.", "I think we should leave."),
            (
                "We should, uh, start tomorrow.",
                "We should start tomorrow.",
            ),
            (
                "I was, um, wondering if you're free.",
                "I was wondering if you're free.",
            ),
            ("I I I think we should go.", "I think we should go."),
            ("Can you can you send it?", "Can you send it?"),
            (
                "We need to we need to finish this.",
                "We need to finish this.",
            ),
        ] {
            assert_eq!(clean(input, true, true), want);
            assert_eq!(clean(want, true, true), want);
        }
    }

    #[test]
    fn preserve_ambiguous_and_protected_text() {
        for s in [
            "Um",
            "Uh huh.",
            "The word um is a filler.",
            "I had had enough.",
            "No no no.",
            "Very very good.",
            "That that person was right.",
            "I like it.",
            "I  know.",
            "The word 'um' is a filler.",
            "Um, user@example.com",
            "Um, example.org",
            "Um, foo_bar",
            "Um, 3.14",
            "Um, café",
            "Um, hello\nthere",
            "Um, https://a.b",
            "Um, \"hello\"",
        ] {
            assert_eq!(clean(s, true, true), s);
        }
        assert_eq!(clean("Um, I I agree.", false, true), "Um, I agree.");
        assert_eq!(clean("Um, I I agree.", true, false), "I I agree.");
    }
}
