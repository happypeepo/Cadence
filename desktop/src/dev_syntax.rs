//! Deterministic, zero-LLM spoken developer syntax formatter.
//!
//! Two strict safety tiers:
//! 1. Explicit casing directives (prefix and suffix):
//!    - `camel case ...`, `pascal case ...`, `snake case ...`,
//!      `screaming snake [case] ...`, `kebab case ...`
//!    - `<2..=5 words> in snake/camel/pascal/kebab/screaming snake case`
//! 2. Unambiguous dev tokens:
//!    - CLI flags: `dash dash <word>` -> `--<word>`, guarded `<cmd> ... dash <letter>` -> `-<letter>`
//!    - Emails: `<local> at <domain> dot <tld>`
//!    - Filenames, domains & paths: `<ident> dot <code_ext>`, `dot`/`slash` chains
//!    - Code symbols & hex colors: `double colon` -> `::`, `fat arrow` -> `=>`,
//!      `thin arrow` -> `->`, `double equals` -> `==`, `not equals` -> `!=`,
//!      `hash <6-hex>` -> `#ff5733`

#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    lead: String,
    core: String,
    trail: String,
}

impl Token {
    fn parse(raw: &str) -> Self {
        let lead_end = raw
            .char_indices()
            .find(|&(_, c)| !is_lead_punct(c))
            .map_or(raw.len(), |(i, _)| i);
        let rest = &raw[lead_end..];
        let trail_start = rest
            .char_indices()
            .rev()
            .find(|&(_, c)| !is_trail_punct(c))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let core = &rest[..trail_start];
        if core.is_empty() {
            Self {
                lead: String::new(),
                core: raw.to_owned(),
                trail: String::new(),
            }
        } else {
            Self {
                lead: raw[..lead_end].to_owned(),
                core: core.to_owned(),
                trail: rest[trail_start..].to_owned(),
            }
        }
    }

    fn render(&self) -> String {
        let mut s = String::with_capacity(self.lead.len() + self.core.len() + self.trail.len());
        s.push_str(&self.lead);
        s.push_str(&self.core);
        s.push_str(&self.trail);
        s
    }

    fn is_word(&self, w: &str) -> bool {
        self.core.eq_ignore_ascii_case(w)
    }

    fn is_bare_word(&self, w: &str) -> bool {
        self.lead.is_empty() && self.trail.is_empty() && self.core.eq_ignore_ascii_case(w)
    }
}

fn is_lead_punct(c: char) -> bool {
    matches!(c, '(' | '[' | '{' | '"' | '\'' | '`')
}

fn is_trail_punct(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | '?' | '!' | ';' | ':' | ')' | ']' | '}' | '"' | '\'' | '`'
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaseStyle {
    Camel,
    Pascal,
    Snake,
    ScreamingSnake,
    Kebab,
}

impl CaseStyle {
    fn format(self, words: &[&str]) -> String {
        match self {
            Self::Camel => {
                let mut out = String::new();
                for (i, w) in words.iter().enumerate() {
                    if i == 0 {
                        out.push_str(&w.to_ascii_lowercase());
                    } else {
                        push_capitalized(&mut out, w);
                    }
                }
                out
            }
            Self::Pascal => {
                let mut out = String::new();
                for w in words {
                    push_capitalized(&mut out, w);
                }
                out
            }
            Self::Snake => words
                .iter()
                .map(|w| w.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join("_"),
            Self::ScreamingSnake => words
                .iter()
                .map(|w| w.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join("_"),
            Self::Kebab => words
                .iter()
                .map(|w| w.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join("-"),
        }
    }
}

fn push_capitalized(out: &mut String, word: &str) {
    let mut chars = word.chars();
    if let Some(first) = chars.next() {
        out.push(first.to_ascii_uppercase());
        for c in chars {
            out.push(c.to_ascii_lowercase());
        }
    }
}

fn is_english_or_auto(language: Option<&str>) -> bool {
    match language {
        None => true,
        Some(lang) => {
            let trimmed = lang.trim();
            trimmed.eq_ignore_ascii_case("auto")
                || trimmed
                    .split(['-', '_'])
                    .next()
                    .is_some_and(|code| code.eq_ignore_ascii_case("en"))
        }
    }
}

/// Apply deterministic spoken dev-syntax formatting when `language` is `None`,
/// `"auto"`, or English (`en`, `en-*`, `en_*` case-insensitively).
/// Returns the input unchanged for other languages or when no pattern matches.
pub fn apply_for_language(text: &str, language: Option<&str>) -> String {
    if !is_english_or_auto(language) || text.is_empty() {
        return text.to_owned();
    }
    if text.contains('\n') {
        let mut any_changed = false;
        let lines: Vec<String> = text
            .split('\n')
            .map(|line| {
                let next = apply_line(line);
                if next != line {
                    any_changed = true;
                }
                next
            })
            .collect();
        return if any_changed {
            lines.join("\n")
        } else {
            text.to_owned()
        };
    }
    apply_line(text)
}

/// Apply deterministic spoken dev-syntax formatting to an English transcript.
/// Returns the input unchanged if no high-confidence dev-syntax pattern matches.
#[cfg(test)]
pub fn apply(text: &str) -> String {
    apply_for_language(text, Some("en"))
}

fn apply_line(line: &str) -> String {
    let mut tokens: Vec<Token> = line.split_whitespace().map(Token::parse).collect();
    if tokens.is_empty() {
        return line.to_owned();
    }
    let mut changed = false;
    changed |= apply_casing_directives(&mut tokens);
    changed |= apply_symbols_and_hex(&mut tokens);
    changed |= apply_emails(&mut tokens);
    changed |= apply_dot_chains(&mut tokens);
    changed |= apply_slash_chains(&mut tokens);
    changed |= apply_cli_flags(&mut tokens);
    if !changed {
        return line.to_owned();
    }
    tokens
        .iter()
        .map(Token::render)
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// Tier 1: Explicit casing directives
// ---------------------------------------------------------------------------

fn match_case_trigger(tokens: &[Token], i: usize, allow_trail_on_last: bool) -> Option<(CaseStyle, usize)> {
    let t0 = tokens.get(i)?;
    if !t0.trail.is_empty() {
        return None;
    }
    if t0.is_word("screaming") {
        let t1 = tokens.get(i + 1)?;
        if !t1.lead.is_empty() || !t1.is_word("snake") {
            return None;
        }
        if t1.trail.is_empty() {
            if let Some(t2) = tokens.get(i + 2) {
                if t2.lead.is_empty()
                    && t2.is_word("case")
                    && (allow_trail_on_last || t2.trail.is_empty())
                {
                    return Some((CaseStyle::ScreamingSnake, 3));
                }
            }
        }
        if allow_trail_on_last || t1.trail.is_empty() {
            return Some((CaseStyle::ScreamingSnake, 2));
        }
        return None;
    }
    let style = if t0.is_word("camel") {
        CaseStyle::Camel
    } else if t0.is_word("pascal") {
        CaseStyle::Pascal
    } else if t0.is_word("snake") {
        CaseStyle::Snake
    } else if t0.is_word("kebab") {
        CaseStyle::Kebab
    } else {
        return None;
    };
    let t1 = tokens.get(i + 1)?;
    if !t1.lead.is_empty() || !t1.is_word("case") {
        return None;
    }
    if !allow_trail_on_last && !t1.trail.is_empty() {
        return None;
    }
    Some((style, 2))
}

fn is_ident_word(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 32
        && w.bytes().all(|b| b.is_ascii_alphanumeric())
        && w.bytes().any(|b| b.is_ascii_alphabetic())
}

fn is_prefix_stop_word(w: &str) -> bool {
    const STOP: &[&str] = &[
        "a", "an", "the", "and", "or", "but", "if", "when", "while", "where", "that", "which",
        "who", "whom", "whose", "because", "so", "then", "than", "as", "for", "in", "on", "at",
        "to", "from", "into", "onto", "with", "without", "about", "after", "before", "between",
        "under", "over", "through", "during", "here", "there", "now", "today", "instead", "please",
        "is", "are", "was", "were", "be", "been", "being", "have", "has", "had", "do", "does",
        "did", "will", "would", "should", "could", "can", "may", "might", "must", "shall", "not",
        "never", "always", "only", "just", "also", "very", "it", "its", "this", "these", "those",
        "they", "them", "their", "we", "us", "our", "you", "your", "he", "him", "his", "she",
        "her", "i", "me", "my", "works", "looks", "makes", "means", "helps", "avoids", "uses",
        "reads", "feels", "seems", "becomes", "remains", "stays", "dot", "slash", "dash", "double",
        "fat", "thin", "hash", "equals",
    ];
    STOP.iter().any(|s| w.eq_ignore_ascii_case(s))
}

fn is_suffix_stop_word(w: &str) -> bool {
    if is_prefix_stop_word(w) {
        return true;
    }
    const EXTRA: &[&str] = &[
        "call", "called", "named", "name", "rename", "create", "define", "declare", "add", "set",
        "use", "write", "wrote", "type", "make", "change", "return", "returns", "expect",
        "expects", "pass", "take", "takes", "format", "convert", "prefer", "variable", "variables",
        "function", "functions", "method", "methods", "class", "struct", "enum", "trait", "field",
        "constant", "param", "parameter", "file", "column", "table", "key", "prop", "property",
        "flag", "option", "route", "endpoint", "component", "module", "package", "identifier",
        "identifiers", "symbol", "string", "text", "word", "words", "output", "input",
    ];
    EXTRA.iter().any(|s| w.eq_ignore_ascii_case(s))
}

fn apply_casing_directives(tokens: &mut Vec<Token>) -> bool {
    let mut changed = false;

    // 1. Suffix directives: `<2..=5 words> in <style> case`
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].is_bare_word("in") {
            if let Some((style, trig_len)) = match_case_trigger(tokens, i + 1, true) {
                if tokens[i + 1].lead.is_empty() {
                    let end = i + trig_len; // inclusive index of last trigger token
                    // Scan backwards for 2..=5 identifier words before `in`.
                    let mut start = i;
                    let mut count = 0;
                    while start > 0 && count < 5 {
                        let prev = &tokens[start - 1];
                        if !prev.trail.is_empty() || !is_ident_word(&prev.core) {
                            break;
                        }
                        if prev.is_word("by") {
                            // Allow "by" only when sandwiched (e.g. "get user by id").
                            let has_prev = start >= 2
                                && tokens[start - 2].trail.is_empty()
                                && is_ident_word(&tokens[start - 2].core)
                                && !is_suffix_stop_word(&tokens[start - 2].core);
                            if count > 0 && has_prev && prev.lead.is_empty() {
                                start -= 1;
                                count += 1;
                                continue;
                            }
                            break;
                        }
                        if is_suffix_stop_word(&prev.core) {
                            break;
                        }
                        start -= 1;
                        count += 1;
                        if !prev.lead.is_empty() {
                            break;
                        }
                    }
                    if (2..=5).contains(&count)
                        && tokens[start]
                            .core
                            .bytes()
                            .next()
                            .is_some_and(|b| b.is_ascii_alphabetic())
                    {
                        let words: Vec<&str> =
                            tokens[start..i].iter().map(|t| t.core.as_str()).collect();
                        let replacement = Token {
                            lead: tokens[start].lead.clone(),
                            core: style.format(&words),
                            trail: tokens[end].trail.clone(),
                        };
                        tokens.splice(start..=end, [replacement]);
                        changed = true;
                        i = start + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    // 2. Prefix directives: `<style> case <2..=6 words>`
    let mut i = 0;
    while i < tokens.len() {
        if let Some((style, trig_len)) = match_case_trigger(tokens, i, false) {
            let mut end = i + trig_len;
            let mut words_idx: Vec<usize> = Vec::new();
            while end < tokens.len() && words_idx.len() < 6 {
                let tok = &tokens[end];
                if !tok.lead.is_empty() || !is_ident_word(&tok.core) {
                    break;
                }
                if tok.is_word("by") {
                    // Allow "by" only when sandwiched between identifier words.
                    let has_next = tok.trail.is_empty()
                        && end + 1 < tokens.len()
                        && tokens[end + 1].lead.is_empty()
                        && is_ident_word(&tokens[end + 1].core)
                        && !is_prefix_stop_word(&tokens[end + 1].core);
                    if !words_idx.is_empty() && has_next {
                        words_idx.push(end);
                        end += 1;
                        continue;
                    }
                    break;
                }
                if is_prefix_stop_word(&tok.core) {
                    break;
                }
                if words_idx.is_empty()
                    && !tok
                        .core
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_alphabetic())
                {
                    break;
                }
                words_idx.push(end);
                let has_trail = !tok.trail.is_empty();
                end += 1;
                if has_trail {
                    break;
                }
            }
            if words_idx.len() >= 2 {
                let last_idx = *words_idx.last().unwrap();
                let words: Vec<&str> = words_idx
                    .iter()
                    .map(|&idx| tokens[idx].core.as_str())
                    .collect();
                let replacement = Token {
                    lead: tokens[i].lead.clone(),
                    core: style.format(&words),
                    trail: tokens[last_idx].trail.clone(),
                };
                tokens.splice(i..=last_idx, [replacement]);
                changed = true;
                i += 1;
                continue;
            }
        }
        i += 1;
    }

    changed
}

// ---------------------------------------------------------------------------
// Tier 2A: Unambiguous code symbols and 6-digit hex colors
// ---------------------------------------------------------------------------

fn spoken_hex_part(w: &str) -> Option<String> {
    let digit = match w.to_ascii_lowercase().as_str() {
        "zero" | "oh" => Some("0"),
        "one" => Some("1"),
        "two" => Some("2"),
        "three" => Some("3"),
        "four" => Some("4"),
        "five" => Some("5"),
        "six" => Some("6"),
        "seven" => Some("7"),
        "eight" => Some("8"),
        "nine" => Some("9"),
        _ => None,
    };
    if let Some(d) = digit {
        return Some(d.to_owned());
    }
    if !w.is_empty() && w.len() <= 6 && w.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(w.to_ascii_lowercase());
    }
    None
}

fn is_scoped_ident(w: &str) -> bool {
    !w.is_empty()
        && !is_prefix_stop_word(w)
        && !matches!(
            w.to_ascii_lowercase().as_str(),
            "use" | "write" | "type" | "add" | "put" | "insert" | "like" | "using"
        )
        && w.split("::").all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && part
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        })
}

fn has_hex_color_cue(tokens: &[Token], idx: usize) -> bool {
    let min_i = idx.saturating_sub(3);
    for j in (min_i..idx).rev() {
        if !tokens[j].trail.is_empty() {
            return false;
        }
        if matches!(
            tokens[j].core.to_ascii_lowercase().as_str(),
            "color" | "colour" | "hex" | "background" | "fill" | "stroke"
        ) {
            return true;
        }
    }
    false
}

fn is_symbol_prev_guard(w: &str) -> bool {
    matches!(
        w.to_ascii_lowercase().as_str(),
        "a" | "an"
            | "the"
            | "my"
            | "his"
            | "her"
            | "their"
            | "our"
            | "your"
            | "are"
            | "were"
            | "is"
            | "was"
            | "be"
            | "been"
    )
}

fn is_symbol_operand(tok: &Token) -> bool {
    let w = &tok.core;
    if w.is_empty() {
        return false;
    }
    if tok.lead.contains('"')
        || tok.lead.contains('\'')
        || tok.trail.contains('"')
        || tok.trail.contains('\'')
    {
        return true;
    }
    if w.bytes()
        .any(|b| b.is_ascii_digit() || matches!(b, b'_' | b'.' | b':' | b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/'))
    {
        return true;
    }
    if !w.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    !matches!(
        w.to_ascii_lowercase().as_str(),
        "a" | "an"
            | "the"
            | "in"
            | "on"
            | "at"
            | "of"
            | "to"
            | "for"
            | "with"
            | "from"
            | "by"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "my"
            | "his"
            | "her"
            | "their"
            | "our"
            | "your"
            | "its"
            | "this"
            | "that"
            | "these"
            | "those"
            | "and"
            | "or"
            | "but"
            | "if"
            | "when"
            | "while"
            | "then"
            | "here"
            | "there"
            | "use"
            | "type"
            | "add"
            | "insert"
            | "like"
            | "not"
            | "no"
            | "yes"
            | "sign"
            | "hit"
            | "him"
            | "felt"
            | "saw"
            | "drew"
            | "book"
    )
}

fn is_valid_binary_symbol_context(tokens: &[Token], i: usize, sym: &str) -> bool {
    let has_prev = i > 0
        && tokens[i - 1]
            .trail
            .bytes()
            .all(|b| matches!(b, b'"' | b'\'' | b')' | b']' | b'}'));
    let has_next = i + 2 < tokens.len()
        && tokens[i + 2]
            .lead
            .bytes()
            .all(|b| matches!(b, b'"' | b'\'' | b'(' | b'[' | b'{'));

    // Preserve standalone leading variable comparisons like "a double equals b" / "a not equals b".
    let prev_is_var_a = has_prev
        && matches!(sym, "==" | "!=")
        && tokens[i - 1].core.eq_ignore_ascii_case("a")
        && (i == 1
            || matches!(
                tokens[i - 2].core.to_ascii_lowercase().as_str(),
                "if" | "while" | "when" | "where" | "assert" | "check" | "and" | "or"
            ))
        && has_next
        && is_symbol_operand(&tokens[i + 2]);

    if has_prev && !prev_is_var_a && is_symbol_prev_guard(&tokens[i - 1].core) {
        return false;
    }

    let left_ok = prev_is_var_a || (has_prev && is_symbol_operand(&tokens[i - 1]));
    let right_ok = has_next && is_symbol_operand(&tokens[i + 2]);
    left_ok || right_ok
}

fn apply_symbols_and_hex(tokens: &mut Vec<Token>) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < tokens.len() {
        // `hash <6-hex>` -> `#ff5733` (require at least one digit or explicit color cue)
        if tokens[i].trail.is_empty() && tokens[i].is_word("hash") {
            let mut hex = String::new();
            let mut j = i + 1;
            let mut last_idx = i;
            while j < tokens.len() && hex.len() < 6 {
                let tok = &tokens[j];
                if !tok.lead.is_empty() {
                    break;
                }
                let Some(part) = spoken_hex_part(&tok.core) else {
                    break;
                };
                if hex.len() + part.len() > 6 {
                    break;
                }
                hex.push_str(&part);
                last_idx = j;
                let ended = !tok.trail.is_empty();
                j += 1;
                if ended {
                    break;
                }
            }
            if hex.len() == 6
                && (hex.bytes().any(|b| b.is_ascii_digit()) || has_hex_color_cue(tokens, i))
            {
                let replacement = Token {
                    lead: tokens[i].lead.clone(),
                    core: format!("#{hex}"),
                    trail: tokens[last_idx].trail.clone(),
                };
                tokens.splice(i..=last_idx, [replacement]);
                changed = true;
                i += 1;
                continue;
            }
        }

        // Two-word unambiguous symbols.
        if i + 1 < tokens.len() && tokens[i].trail.is_empty() && tokens[i + 1].lead.is_empty() {
            let sym = if tokens[i].is_word("double") && tokens[i + 1].is_word("colon") {
                Some("::")
            } else if tokens[i].is_word("fat") && tokens[i + 1].is_word("arrow") {
                Some("=>")
            } else if tokens[i].is_word("thin") && tokens[i + 1].is_word("arrow") {
                Some("->")
            } else if tokens[i].is_word("double") && tokens[i + 1].is_word("equals") {
                Some("==")
            } else if tokens[i].is_word("not") && tokens[i + 1].is_word("equals") {
                Some("!=")
            } else {
                None
            };

            if let Some(sym) = sym {
                if sym != "::" && !is_valid_binary_symbol_context(tokens, i, sym) {
                    i += 1;
                    continue;
                }
                if sym == "::"
                    && i > 0
                    && i + 2 < tokens.len()
                    && tokens[i - 1].trail.is_empty()
                    && tokens[i].lead.is_empty()
                    && tokens[i + 1].trail.is_empty()
                    && tokens[i + 2].lead.is_empty()
                    && is_scoped_ident(&tokens[i - 1].core)
                    && is_scoped_ident(&tokens[i + 2].core)
                {
                    let replacement = Token {
                        lead: tokens[i - 1].lead.clone(),
                        core: format!("{}::{}", tokens[i - 1].core, tokens[i + 2].core),
                        trail: tokens[i + 2].trail.clone(),
                    };
                    tokens.splice((i - 1)..=(i + 2), [replacement]);
                    changed = true;
                    // Keep i at the token right after the merged one so chained `::` continues.
                    continue;
                }
                let replacement = Token {
                    lead: tokens[i].lead.clone(),
                    core: sym.to_owned(),
                    trail: tokens[i + 1].trail.clone(),
                };
                tokens.splice(i..=(i + 1), [replacement]);
                changed = true;
                i += 1;
                continue;
            }
        }
        i += 1;
    }
    changed
}

// ---------------------------------------------------------------------------
// Tier 2B: Emails (`<local> at <domain> dot <tld>`)
// ---------------------------------------------------------------------------

const EMAIL_TLDS: &[&str] = &[
    "com", "org", "net", "dev", "io", "co", "ai", "app", "edu", "gov", "mil", "info", "me", "uk",
    "de", "fr", "ca", "au", "jp", "in", "nl", "ch", "se", "es", "it", "br", "xyz", "tech", "cloud",
    "gg", "so", "to", "tv", "us", "eu",
];

const WEB_TLDS: &[&str] = &[
    "com", "org", "net", "dev", "io", "co", "ai", "app", "edu", "gov", "mil", "info", "me", "uk",
    "de", "fr", "ca", "au", "jp", "nl", "ch", "se", "es", "it", "br", "xyz", "tech", "cloud", "gg",
    "so", "tv", "us", "eu",
];

fn is_email_tld(w: &str) -> bool {
    EMAIL_TLDS.iter().any(|t| w.eq_ignore_ascii_case(t))
}

fn is_web_tld(w: &str) -> bool {
    WEB_TLDS.iter().any(|t| w.eq_ignore_ascii_case(t))
}

fn is_domain_label(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 63
        && !w.eq_ignore_ascii_case("dot")
        && !w.eq_ignore_ascii_case("slash")
        && !w.eq_ignore_ascii_case("at")
        && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && w.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && w.bytes().last().is_some_and(|b| b.is_ascii_alphanumeric())
}

fn is_email_local_part(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 64
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'.'))
        && w.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && w.bytes().last().is_some_and(|b| b.is_ascii_alphanumeric())
}

fn is_subject_pronoun(w: &str) -> bool {
    matches!(
        w.to_ascii_lowercase().as_str(),
        "i" | "you" | "he" | "she" | "it" | "we" | "they"
    )
}

fn is_email_local_stop_word(w: &str) -> bool {
    const STOP: &[&str] = &[
        "a", "an", "the", "to", "from", "at", "dot", "slash", "dash", "in", "on", "of", "by",
        "for", "with", "about", "and", "or", "but", "is", "are", "was", "were", "be", "been",
        "email", "send", "forward", "contact", "ping", "reach", "cc", "bcc", "live", "lives",
        "lived", "living", "hosted", "available", "found", "located", "deployed", "running",
        "served", "listening", "look", "looks", "looked", "looking", "stare", "stares", "stared",
        "staring", "point", "points", "pointed", "pointing", "aim", "aims", "aimed", "aiming",
        "glance", "glances", "glanced", "smile", "smiles", "smiled", "see", "seen", "saw",
        "seeing", "check", "checks", "checked", "checking", "arrive", "arrives", "arrived",
        "arriving", "meet", "met", "meeting", "stay", "stays", "stayed", "staying", "work",
        "works", "worked", "working", "call", "calls", "called", "calling", "go", "goes", "went",
        "gone", "going", "start", "starts", "started", "end", "ends", "ended", "open", "opens",
        "opened", "close", "closes", "closed", "here", "there", "back", "up", "down", "over",
        "out", "off", "away", "right", "left", "server", "docs", "site", "page", "link", "url",
        "endpoint", "file", "my", "our", "your", "this", "that", "it",
    ];
    STOP.iter().any(|s| w.eq_ignore_ascii_case(s))
}

fn apply_emails(tokens: &mut Vec<Token>) -> bool {
    let mut changed = false;
    let mut i = 1;
    while i + 1 < tokens.len() {
        if !tokens[i].is_bare_word("at") {
            i += 1;
            continue;
        }

        // Parse right side: `<label> (dot <label>)+` (or already-dotted `example.com`).
        let mut domain_parts: Vec<String> = Vec::new();
        let mut r = i + 1;
        let mut r_end = None;

        if tokens[r].lead.is_empty() {
            if tokens[r].core.contains('.')
                && tokens[r].core.split('.').all(is_domain_label)
                && tokens[r].core.rsplit('.').next().is_some_and(is_email_tld)
            {
                domain_parts.push(tokens[r].core.to_ascii_lowercase());
                r_end = Some(r);
            } else if is_domain_label(&tokens[r].core) && tokens[r].trail.is_empty() {
                domain_parts.push(tokens[r].core.to_ascii_lowercase());
                r += 1;
                while r + 1 < tokens.len()
                    && tokens[r].is_bare_word("dot")
                    && tokens[r + 1].lead.is_empty()
                    && is_domain_label(&tokens[r + 1].core)
                {
                    domain_parts.push(tokens[r + 1].core.to_ascii_lowercase());
                    let ended = !tokens[r + 1].trail.is_empty();
                    r_end = Some(r + 1);
                    r += 2;
                    if ended {
                        break;
                    }
                }
            }
        }

        let Some(end_idx) = r_end else {
            i += 1;
            continue;
        };
        let valid_domain = (domain_parts.len() >= 2
            && domain_parts.last().is_some_and(|t| is_email_tld(t)))
            || (domain_parts.len() == 1 && domain_parts[0].contains('.'));
        if !valid_domain {
            i += 1;
            continue;
        }

        // Emails never continue into `/path` (e.g. "docs live at docs dot cadence dot dev slash setup").
        if tokens[end_idx].trail.is_empty()
            && end_idx + 1 < tokens.len()
            && tokens[end_idx + 1].is_bare_word("slash")
        {
            i += 1;
            continue;
        }

        // Parse left side: `<part> (dot <part>)*` (up to 3 parts).
        let mut local_parts: Vec<String> = Vec::new();
        let mut start_idx = i - 1;
        if tokens[start_idx].trail.is_empty()
            && is_email_local_part(&tokens[start_idx].core)
            && !is_email_local_stop_word(&tokens[start_idx].core)
        {
            local_parts.push(tokens[start_idx].core.to_ascii_lowercase());
            while local_parts.len() < 3
                && start_idx >= 2
                && tokens[start_idx].lead.is_empty()
                && tokens[start_idx - 1].is_bare_word("dot")
                && tokens[start_idx - 2].trail.is_empty()
                && is_email_local_part(&tokens[start_idx - 2].core)
                && !is_email_local_stop_word(&tokens[start_idx - 2].core)
            {
                start_idx -= 2;
                local_parts.push(tokens[start_idx].core.to_ascii_lowercase());
            }
        }

        if local_parts.is_empty() {
            i += 1;
            continue;
        }
        // Reject `<pronoun> <verb> at <domain>` prose clauses (e.g. "She smiled at google.com").
        if local_parts.len() == 1
            && start_idx > 0
            && tokens[start_idx - 1].trail.is_empty()
            && is_subject_pronoun(&tokens[start_idx - 1].core)
        {
            i += 1;
            continue;
        }
        local_parts.reverse();
        let email = format!("{}@{}", local_parts.join("."), domain_parts.join("."));
        let replacement = Token {
            lead: tokens[start_idx].lead.clone(),
            core: email,
            trail: tokens[end_idx].trail.clone(),
        };
        tokens.splice(start_idx..=end_idx, [replacement]);
        changed = true;
        i = start_idx + 1;
    }
    changed
}

// ---------------------------------------------------------------------------
// Tier 2C: Filenames, domains & paths (`dot` / `slash` chains)
// ---------------------------------------------------------------------------

const CODE_EXTENSIONS: &[&str] = &[
    "rs", "py", "js", "jsx", "ts", "tsx", "mjs", "cjs", "go", "rb", "java", "kt", "kts", "swift",
    "c", "h", "cc", "cpp", "hpp", "cs", "php", "lua", "zig", "ex", "exs", "erl", "hs", "ml", "mli",
    "scala", "clj", "jl", "dart", "sh", "bash", "zsh", "fish", "ps1", "bat", "sql", "html", "htm",
    "css", "scss", "sass", "less", "vue", "svelte", "json", "jsonc", "jsonl", "toml", "yaml",
    "yml", "xml", "csv", "tsv", "ini", "cfg", "conf", "env", "md", "mdx", "txt", "rst", "tex",
    "pdf", "svg", "png", "jpg", "jpeg", "webp", "gif", "wasm", "lock", "log", "proto", "graphql",
    "gql", "tf", "hcl", "nix", "cmake", "gradle", "plist", "dmg", "pkg", "deb", "rpm", "tar", "gz",
    "zip", "gguf", "onnx", "bin", "wav", "mp3", "mp4",
];

fn is_code_ext(w: &str) -> bool {
    CODE_EXTENSIONS.iter().any(|e| w.eq_ignore_ascii_case(e))
}

fn is_path_segment(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 64
        && !is_path_stop_word(w)
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && w.bytes().any(|b| b.is_ascii_alphanumeric())
}

fn is_path_stop_word(w: &str) -> bool {
    const STOP: &[&str] = &[
        "a", "an", "the", "and", "or", "but", "if", "when", "while", "that", "this", "these",
        "those", "is", "are", "was", "were", "be", "been", "being", "will", "would", "should",
        "could", "can", "of", "in", "on", "at", "to", "for", "with", "from", "into", "by", "as",
        "it", "its", "he", "him", "his", "she", "her", "we", "us", "our", "you", "your", "they",
        "them", "their", "i", "me", "my", "dot", "slash", "dash", "yes", "no", "not",
    ];
    STOP.iter().any(|s| w.eq_ignore_ascii_case(s))
}

fn is_known_dir(w: &str) -> bool {
    const DIRS: &[&str] = &[
        "src", "lib", "bin", "cmd", "pkg", "internal", "app", "apps", "web", "api", "docs", "doc",
        "tests", "test", "spec", "bench", "scripts", "config", "configs", "assets", "public",
        "static", "components", "pages", "routes", "utils", "helpers", "models", "views",
        "controllers", "crates", "desktop", "packages", "modules", "include", "build", "dist",
        "out", "target", "tmp", "var", "etc", "usr", "opt", "home",
    ];
    DIRS.iter().any(|d| w.eq_ignore_ascii_case(d))
}

fn has_dot_ext_or_tld(w: &str) -> bool {
    w.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && (is_code_ext(ext) || is_web_tld(ext)))
}

fn apply_dot_chains(tokens: &mut Vec<Token>) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i + 2 < tokens.len() {
        if tokens[i].trail.is_empty()
            && is_path_segment(&tokens[i].core)
            && tokens[i + 1].is_bare_word("dot")
            && tokens[i + 2].lead.is_empty()
            && is_path_segment(&tokens[i + 2].core)
        {
            let mut segs: Vec<&str> = vec![tokens[i].core.as_str(), tokens[i + 2].core.as_str()];
            let mut end = i + 2;
            while tokens[end].trail.is_empty()
                && end + 2 < tokens.len()
                && tokens[end + 1].is_bare_word("dot")
                && tokens[end + 2].lead.is_empty()
                && is_path_segment(&tokens[end + 2].core)
            {
                segs.push(tokens[end + 2].core.as_str());
                end += 2;
            }
            let last = *segs.last().unwrap();
            let is_file = is_code_ext(last);
            let is_domain = !is_file && is_web_tld(last);
            if is_file || is_domain {
                let joined = if is_domain {
                    segs.iter()
                        .map(|s| s.to_ascii_lowercase())
                        .collect::<Vec<_>>()
                        .join(".")
                } else {
                    let mut parts: Vec<String> =
                        segs[..segs.len() - 1].iter().map(|s| (*s).to_owned()).collect();
                    parts.push(last.to_ascii_lowercase());
                    parts.join(".")
                };
                let replacement = Token {
                    lead: tokens[i].lead.clone(),
                    core: joined,
                    trail: tokens[end].trail.clone(),
                };
                tokens.splice(i..=end, [replacement]);
                changed = true;
                i += 1;
                continue;
            }
        }
        i += 1;
    }
    changed
}

fn apply_slash_chains(tokens: &mut Vec<Token>) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i + 2 < tokens.len() {
        if tokens[i].trail.is_empty()
            && is_path_segment(&tokens[i].core)
            && tokens[i + 1].is_bare_word("slash")
            && tokens[i + 2].lead.is_empty()
            && is_path_segment(&tokens[i + 2].core)
        {
            let mut segs: Vec<&str> = vec![tokens[i].core.as_str(), tokens[i + 2].core.as_str()];
            let mut end = i + 2;
            while tokens[end].trail.is_empty()
                && end + 2 < tokens.len()
                && tokens[end + 1].is_bare_word("slash")
                && tokens[end + 2].lead.is_empty()
                && is_path_segment(&tokens[end + 2].core)
            {
                segs.push(tokens[end + 2].core.as_str());
                end += 2;
            }
            let safe = segs.len() >= 3
                || is_known_dir(segs[0])
                || segs.iter().any(|s| has_dot_ext_or_tld(s));
            if safe {
                let replacement = Token {
                    lead: tokens[i].lead.clone(),
                    core: segs.join("/"),
                    trail: tokens[end].trail.clone(),
                };
                tokens.splice(i..=end, [replacement]);
                changed = true;
                i += 1;
                continue;
            }
        }
        i += 1;
    }
    changed
}

// ---------------------------------------------------------------------------
// Tier 2D: CLI flags (`dash dash <word>`, guarded `<cmd> ... dash <letter>`)
// ---------------------------------------------------------------------------

const CLI_COMMANDS: &[&str] = &[
    "git", "cargo", "rustc", "rustup", "npm", "npx", "pnpm", "yarn", "bun", "node", "deno",
    "python", "python3", "pip", "pip3", "uv", "pytest", "ruff", "docker", "podman", "kubectl",
    "helm", "terraform", "gh", "curl", "wget", "ssh", "scp", "rsync", "ls", "rm", "cp", "mv",
    "mkdir", "chmod", "chown", "find", "grep", "rg", "sed", "awk", "tar", "zip", "unzip", "gzip",
    "make", "cmake", "ninja", "gcc", "clang", "go", "brew", "apt", "dnf", "pacman", "systemctl",
    "journalctl", "ps", "kill", "lsof", "netstat", "ping", "dig", "nc", "jq", "xargs", "sort",
    "uniq", "wc", "head", "tail", "cat", "diff", "patch", "tmux", "screen", "vim", "nvim", "code",
    "open", "say", "ffmpeg", "ffprobe", "sqlite3", "psql", "mysql", "redis-cli", "aws", "gcloud",
    "az", "fly", "vercel", "netlify", "just", "bazel", "gradle", "mvn", "dotnet", "swift",
    "xcodebuild",
];

fn is_cli_command(w: &str) -> bool {
    CLI_COMMANDS.iter().any(|c| w.eq_ignore_ascii_case(c))
}

fn is_flag_word(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 40
        && !w.eq_ignore_ascii_case("dash")
        && w.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && w.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn is_cli_clause_barrier(w: &str) -> bool {
    matches!(
        w.to_ascii_lowercase().as_str(),
        "a" | "an"
            | "the"
            | "my"
            | "your"
            | "our"
            | "this"
            | "and"
            | "or"
            | "but"
            | "to"
            | "of"
            | "for"
            | "with"
            | "in"
            | "on"
            | "that"
            | "which"
            | "then"
            | "because"
            | "so"
            | "if"
            | "when"
    )
}

fn preceded_by_cli_command(tokens: &[Token], idx: usize) -> bool {
    let min_i = idx.saturating_sub(6);
    for j in (min_i..idx).rev() {
        if !tokens[j].trail.is_empty() {
            return false;
        }
        if is_cli_command(&tokens[j].core) {
            return true;
        }
        if is_cli_clause_barrier(&tokens[j].core) {
            return false;
        }
    }
    false
}

fn apply_cli_flags(tokens: &mut Vec<Token>) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < tokens.len() {
        // Long flag: `dash dash <word>` -> `--<word>`
        if i + 2 < tokens.len()
            && tokens[i].trail.is_empty()
            && tokens[i].is_word("dash")
            && tokens[i + 1].is_bare_word("dash")
            && tokens[i + 2].lead.is_empty()
            && is_flag_word(&tokens[i + 2].core)
            && (preceded_by_cli_command(tokens, i)
                || (i > 0
                    && tokens[i - 1].trail.is_empty()
                    && tokens[i].core.bytes().all(|b| !b.is_ascii_uppercase())
                    && tokens[i + 1].core.bytes().all(|b| !b.is_ascii_uppercase())
                    && tokens[i + 2].core.bytes().all(|b| !b.is_ascii_uppercase())))
        {
            let replacement = Token {
                lead: tokens[i].lead.clone(),
                core: format!("--{}", tokens[i + 2].core),
                trail: tokens[i + 2].trail.clone(),
            };
            tokens.splice(i..=(i + 2), [replacement]);
            changed = true;
            i += 1;
            continue;
        }

        // Guarded short flag: `<cmd> ... dash <letter>` -> `-<letter>`
        if i + 1 < tokens.len()
            && tokens[i].trail.is_empty()
            && tokens[i].is_word("dash")
            && tokens[i + 1].lead.is_empty()
            && tokens[i + 1].core.len() == 1
            && tokens[i + 1].core.as_bytes()[0].is_ascii_alphabetic()
            && preceded_by_cli_command(tokens, i)
        {
            let replacement = Token {
                lead: tokens[i].lead.clone(),
                core: format!("-{}", tokens[i + 1].core),
                trail: tokens[i + 1].trail.clone(),
            };
            tokens.splice(i..=(i + 1), [replacement]);
            changed = true;
            i += 1;
            continue;
        }

        i += 1;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Tier 1: Explicit casing directives (prefix) ---

    #[test]
    fn prefix_camel_case() {
        assert_eq!(
            apply("call camel case get user by id with the session token"),
            "call getUserById with the session token"
        );
    }

    #[test]
    fn prefix_pascal_case() {
        assert_eq!(
            apply("create pascal case user profile card for the dashboard"),
            "create UserProfileCard for the dashboard"
        );
    }

    #[test]
    fn prefix_snake_case() {
        assert_eq!(
            apply("rename to snake case parse config and save."),
            "rename to parse_config and save."
        );
    }

    #[test]
    fn prefix_screaming_snake_with_and_without_case_word() {
        assert_eq!(
            apply("define screaming snake max retry count in the config"),
            "define MAX_RETRY_COUNT in the config"
        );
        assert_eq!(
            apply("set screaming snake case default timeout ms."),
            "set DEFAULT_TIMEOUT_MS."
        );
    }

    #[test]
    fn prefix_kebab_case() {
        assert_eq!(
            apply("use kebab case nav bar item for the class"),
            "use nav-bar-item for the class"
        );
    }

    // --- Tier 1: Explicit casing directives (suffix) ---

    #[test]
    fn suffix_snake_case_benchmark_prompt() {
        assert_eq!(
            apply("the variable is called max retries in snake case"),
            "the variable is called max_retries"
        );
        assert_eq!(
            apply("The variable is called max retries in snake case."),
            "The variable is called max_retries."
        );
    }

    #[test]
    fn suffix_camel_case_with_sandwiched_by() {
        assert_eq!(
            apply("call get user by id in camel case."),
            "call getUserById."
        );
    }

    #[test]
    fn suffix_pascal_case() {
        assert_eq!(
            apply("define user profile card in pascal case"),
            "define UserProfileCard"
        );
    }

    #[test]
    fn suffix_kebab_case() {
        assert_eq!(
            apply("add nav bar item in kebab case"),
            "add nav-bar-item"
        );
    }

    #[test]
    fn suffix_screaming_snake_case() {
        assert_eq!(
            apply("set max retry count in screaming snake case"),
            "set MAX_RETRY_COUNT"
        );
    }

    #[test]
    fn suffix_bounded_to_five_words() {
        assert_eq!(
            apply("alpha beta gamma delta epsilon zeta in snake case"),
            "alpha beta_gamma_delta_epsilon_zeta"
        );
    }

    // --- Tier 2: CLI flags ---

    #[test]
    fn cli_long_flag() {
        assert_eq!(
            apply("run cargo test dash dash release"),
            "run cargo test --release"
        );
        assert_eq!(
            apply("git commit dash dash amend."),
            "git commit --amend."
        );
    }

    #[test]
    fn cli_guarded_short_flag_benchmark_prompt() {
        assert_eq!(
            apply("use git rebase dash i to squash the last three commits"),
            "use git rebase -i to squash the last three commits"
        );
    }

    #[test]
    fn cli_multiple_short_flags() {
        assert_eq!(
            apply("git commit dash a dash m fix"),
            "git commit -a -m fix"
        );
        assert_eq!(
            apply("cargo test dash p cadence-desktop"),
            "cargo test -p cadence-desktop"
        );
    }

    // --- Tier 2: Filenames, domains & paths ---

    #[test]
    fn filename_dot_code_ext_benchmark_prompt() {
        assert_eq!(
            apply("the build failed on line 42 of main dot rs."),
            "the build failed on line 42 of main.rs."
        );
        assert_eq!(
            apply("open Cargo dot toml and package dot json"),
            "open Cargo.toml and package.json"
        );
    }

    #[test]
    fn domain_and_path_benchmark_prompt() {
        assert_eq!(
            apply("the docs live at docs dot cadence dot dev slash setup."),
            "the docs live at docs.cadence.dev/setup."
        );
    }

    #[test]
    fn multi_segment_code_path() {
        assert_eq!(
            apply("edit desktop slash src slash main dot rs"),
            "edit desktop/src/main.rs"
        );
        assert_eq!(
            apply("open src slash dev_syntax dot rs"),
            "open src/dev_syntax.rs"
        );
    }

    // --- Tier 2: Emails ---

    #[test]
    fn email_with_dotted_local_benchmark_prompt() {
        assert_eq!(
            apply("email jane dot doe at example dot com about the invoice"),
            "email jane.doe@example.com about the invoice"
        );
    }

    #[test]
    fn email_simple_benchmark_prompt() {
        assert_eq!(
            apply("forward this to support at cadence dot dev with the logs attached"),
            "forward this to support@cadence.dev with the logs attached"
        );
    }

    // --- Tier 2: Code symbols & hex colors ---

    #[test]
    fn code_symbols_all() {
        assert_eq!(apply("std double colon io double colon Error"), "std::io::Error");
        assert_eq!(apply("x fat arrow x"), "x => x");
        assert_eq!(apply("fn foo thin arrow bool"), "fn foo -> bool");
        assert_eq!(apply("a double equals b"), "a == b");
        assert_eq!(apply("a not equals b"), "a != b");
    }

    #[test]
    fn hex_color_spoken_digits_benchmark_prompt() {
        assert_eq!(
            apply("set the color to hash ff five seven three three."),
            "set the color to #ff5733."
        );
        assert_eq!(
            apply("background is hash FF5733"),
            "background is #ff5733"
        );
        assert_eq!(
            apply("use hash zero zero ff zero zero"),
            "use #00ff00"
        );
    }

    // --- Composition & idempotency ---

    #[test]
    fn composes_casing_with_filename_and_cli_flag() {
        assert_eq!(
            apply("open snake case parse config dot rs and run cargo test dash dash release."),
            "open parse_config.rs and run cargo test --release."
        );
    }

    #[test]
    fn preserves_newlines_and_is_idempotent() {
        let input = "edit main dot rs\nrun git rebase dash i";
        let once = apply(input);
        assert_eq!(once, "edit main.rs\nrun git rebase -i");
        assert_eq!(apply(&once), once);
    }

    // --- Negative prose tests (must remain 100% unchanged) ---

    #[test]
    fn negative_prose_dash_unchanged() {
        for s in [
            "Add a dash of salt to the soup.",
            "Make a mad dash for the exit.",
            "A quick dash I took this morning.",
            "I ran git status. Then a dash I made for coffee.",
            "Use git to make a quick dash I guess.",
            "The dashboard is broken.",
        ] {
            assert_eq!(apply(s), s, "should not alter prose: {s}");
        }
    }

    #[test]
    fn negative_prose_dot_unchanged() {
        for s in [
            "Connect the dots before deciding.",
            "Put a dot on the map.",
            "There is a red dot here.",
            "She arrived on the dot today.",
            "A polka dot dress.",
            "Compute the dot product of two vectors.",
            "I went to main. Dot is my friend.",
        ] {
            assert_eq!(apply(s), s, "should not alter prose: {s}");
        }
    }

    #[test]
    fn negative_prose_at_unchanged() {
        for s in [
            "Meet me at the coffee shop.",
            "Look at that dot on the screen.",
            "We arrived at 3 pm.",
            "The server at home is quiet.",
        ] {
            assert_eq!(apply(s), s, "should not alter prose: {s}");
        }
        // "look at main dot rs" should format the filename, NOT turn into an email.
        assert_eq!(apply("look at main dot rs"), "look at main.rs");
    }

    #[test]
    fn negative_prose_case_unchanged() {
        for s in [
            "Just in case, bring an umbrella.",
            "In case of emergency, break glass.",
            "Use camel case for variable names.",
            "In snake case, words are separated by underscores.",
            "We prefer kebab case when naming files.",
            "Snake case is common in Rust.",
            "What is pascal case?",
            "Write it in snake case.",
            "The output is in snake case.",
            "Variables in snake case are easier to read.",
            "I wrote a function in camel case.",
        ] {
            assert_eq!(apply(s), s, "should not alter prose: {s}");
        }
    }

    #[test]
    fn negative_prose_hash_unchanged() {
        for s in [
            "We had hash browns for breakfast.",
            "Let's hash out the details tomorrow.",
            "Compute the hash of the file.",
            "The hash map is full.",
            "hash 123 is too short.",
            "hash beef is only four hex chars.",
        ] {
            assert_eq!(apply(s), s, "should not alter prose: {s}");
        }
    }

    #[test]
    fn negative_prose_slash_unchanged() {
        for s in [
            "They will slash the budget next quarter.",
            "A slash across the canvas.",
            "Choose yes slash no.",
            "He slash she can decide later.",
            "We need a price slash soon.",
        ] {
            assert_eq!(apply(s), s, "should not alter prose: {s}");
        }
    }

    #[test]
    fn preserves_outer_punctuation_and_empty_inputs() {
        assert_eq!(apply(""), "");
        assert_eq!(apply("   "), "   ");
        assert_eq!(apply("(main dot rs)"), "(main.rs)");
        assert_eq!(
            apply("Email \"jane dot doe at example dot com\", please."),
            "Email \"jane.doe@example.com\", please."
        );
    }

    #[test]
    fn double_colon_standalone_when_prose_neighbors() {
        assert_eq!(
            apply("use double colon for paths"),
            "use :: for paths"
        );
    }

    // --- Regression tests for ordinary prose false positives ---

    #[test]
    fn prose_at_domain_does_not_become_email() {
        let out = apply("She looked at Google dot com.");
        assert!(!out.contains('@'), "must not convert to email: {out}");
        assert_eq!(out, "She looked at google.com.");
        for s in [
            "She looked at google.com.",
            "He stared at github.com.",
            "They pointed at example.org.",
            "We arrived at docs.cadence.dev.",
            "She stayed at airbnb.com.",
            "He aimed at vercel.com.",
            "I am working at stripe.com.",
            "She smiled at reddit.com.",
            "He glanced at news.ycombinator.com.",
            "Call right at example.com.",
            "Go back at example.com.",
        ] {
            assert_eq!(apply(s), s, "should not turn prose into email: {s}");
        }
        assert_eq!(
            apply("Email support at cadence dot dev"),
            "Email support@cadence.dev"
        );
    }

    #[test]
    fn prose_arrows_and_equals_unchanged() {
        for s in [
            "He felt a fat arrow hit him.",
            "She drew a thin arrow on the board.",
            "The thin arrow points right.",
            "These are not equals in my book.",
            "They were double equals.",
            "He saw a double equals sign.",
            "fat arrow",
            "not equals",
        ] {
            assert_eq!(apply(s), s, "should not alter prose symbol phrase: {s}");
        }
        assert_eq!(apply("x not equals y"), "x != y");
        assert_eq!(apply("status not equals zero"), "status != zero");
        assert_eq!(apply("x fat arrow x"), "x => x");
        assert_eq!(apply("fn foo thin arrow bool"), "fn foo -> bool");
        assert_eq!(apply("a double equals b"), "a == b");
        assert_eq!(apply("a not equals b"), "a != b");
    }

    #[test]
    fn prose_all_alpha_hash_words_unchanged() {
        for s in [
            "Hash deface the wall.",
            "hash cafe",
            "hash facade",
            "hash decade",
            "hash deadbe",
        ] {
            assert_eq!(apply(s), s, "should not convert all-alpha hash word: {s}");
        }
        assert_eq!(apply("hash ff5733"), "#ff5733");
        assert_eq!(apply("color hash facade"), "color #facade");
        assert_eq!(apply("fill is hash deface"), "fill is #deface");
    }

    #[test]
    fn prose_dash_dash_title_case_unchanged() {
        for s in [
            "Dash Dash Release.",
            "He shouted Dash Dash Release.",
            "Hello. Dash Dash Release.",
        ] {
            assert_eq!(apply(s), s, "should not convert title-case prose flags: {s}");
        }
        assert_eq!(
            apply("cargo build dash dash release"),
            "cargo build --release"
        );
        assert_eq!(
            apply("pass dash dash verbose to the runner"),
            "pass --verbose to the runner"
        );
    }

    #[test]
    fn apply_for_language_skips_non_english() {
        let input = "open main dot rs and run cargo build dash dash release";
        for lang in [Some("fr"), Some("fr-FR"), Some("de"), Some("de_DE"), Some("es")] {
            assert_eq!(
                apply_for_language(input, lang),
                input,
                "must not rewrite non-English ({lang:?})"
            );
        }
        for lang in [None, Some("auto"), Some("AUTO"), Some("en"), Some("en-US"), Some("EN_gb")] {
            assert_eq!(
                apply_for_language(input, lang),
                "open main.rs and run cargo build --release",
                "should rewrite for {lang:?}"
            );
        }
    }
}
