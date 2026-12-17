//! Explicit "Learn Correction" candidate extraction from user transcript edits.
//!
//! Compares an original transcript with a user-edited version and extracts
//! safe 1-to-3 word substitution candidates (`from -> to`). Candidates are
//! never auto-promoted: the caller must explicitly confirm promotion via
//! [`promote_candidate`] or [`LearnState::promote`].

use std::collections::HashSet;

use crate::dictionary::{Dictionary, ReplacementRule};

const MAX_SPAN_WORDS: usize = 3;
const MAX_CANDIDATE_CHARS: usize = 80;
const MAX_DP_CELLS: usize = 250_000;

/// Common English stopwords that should never be learned as standalone
/// global dictionary replacements.
const STOPWORDS: &[&str] = &[
    "a", "about", "after", "all", "also", "although", "am", "an", "and", "any", "are", "as",
    "at", "be", "because", "been", "before", "being", "below", "between", "both", "but", "by",
    "can", "could", "did", "do", "does", "down", "during", "each", "few", "for", "from", "had",
    "has", "have", "he", "her", "here", "hers", "him", "his", "how", "i", "if", "in", "into",
    "is", "it", "its", "just", "may", "me", "might", "more", "most", "must", "my", "no", "nor",
    "not", "now", "of", "off", "on", "only", "or", "other", "our", "out", "over", "own", "same",
    "shall", "she", "should", "since", "so", "some", "such", "than", "that", "the", "their",
    "them", "then", "there", "these", "they", "this", "those", "though", "through", "to", "too",
    "under", "unless", "until", "up", "us", "very", "was", "we", "were", "what", "when", "where",
    "whether", "which", "while", "who", "why", "will", "with", "would", "yet", "you", "your",
];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LearnCandidate {
    pub from: String,
    pub to: String,
    pub case_sensitive: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LearnState {
    pub entry_id: Option<String>,
    pub original: String,
    pub draft: String,
    dismissed: HashSet<(String, String)>,
}

impl LearnState {
    pub fn start(&mut self, entry_id: impl Into<String>, original: impl Into<String>) {
        let original = original.into();
        self.entry_id = Some(entry_id.into());
        self.draft = original.clone();
        self.original = original;
    }

    pub fn cancel(&mut self) {
        self.entry_id = None;
        self.original.clear();
        self.draft.clear();
    }

    pub fn is_editing(&self, entry_id: &str) -> bool {
        self.entry_id.as_deref() == Some(entry_id)
    }

    pub fn candidates(&self, existing: &[ReplacementRule]) -> Vec<LearnCandidate> {
        if self.entry_id.is_none() {
            return Vec::new();
        }
        extract_candidates(&self.original, &self.draft, existing)
            .into_iter()
            .filter(|c| !self.is_dismissed(c))
            .collect()
    }

    pub fn dismiss(&mut self, candidate: &LearnCandidate) {
        self.dismissed.insert(dismiss_key(candidate));
    }

    pub fn is_dismissed(&self, candidate: &LearnCandidate) -> bool {
        self.dismissed.contains(&dismiss_key(candidate))
    }

    pub fn promote(&mut self, dict: &mut Dictionary, candidate: &LearnCandidate) -> bool {
        promote_candidate(dict, candidate)
    }
}

fn dismiss_key(candidate: &LearnCandidate) -> (String, String) {
    (candidate.from.to_lowercase(), candidate.to.clone())
}

/// Explicitly promotes a confirmed candidate into `dict`.
///
/// Returns `true` if a new replacement rule was added, or `false` if the
/// candidate is empty or already covered by an existing user replacement rule.
pub fn promote_candidate(dict: &mut Dictionary, candidate: &LearnCandidate) -> bool {
    let from = candidate.from.trim();
    let to = candidate.to.trim();
    if from.is_empty() || to.is_empty() || from == to {
        return false;
    }
    if is_covered_by_existing(from, dict.replacements()) {
        return false;
    }
    dict.add_replacement(vec![from.to_string()], to.to_string(), candidate.case_sensitive);
    true
}

/// Extracts safe 1-to-3 word substitution candidates from an edited transcript.
pub fn extract_candidates(
    original: &str,
    edited: &str,
    existing: &[ReplacementRule],
) -> Vec<LearnCandidate> {
    let orig_tokens = tokenize(original);
    let edit_tokens = tokenize(edited);

    // Trim matching prefix and suffix tokens to keep LCS small on long transcripts.
    let prefix = orig_tokens
        .iter()
        .zip(edit_tokens.iter())
        .take_while(|(a, b)| a.core == b.core)
        .count();
    let orig_rem = &orig_tokens[prefix..];
    let edit_rem = &edit_tokens[prefix..];
    let suffix = orig_rem
        .iter()
        .rev()
        .zip(edit_rem.iter().rev())
        .take_while(|(a, b)| a.core == b.core)
        .count();

    let orig_mid = &orig_rem[..orig_rem.len() - suffix];
    let edit_mid = &edit_rem[..edit_rem.len() - suffix];

    if orig_mid.is_empty() || edit_mid.is_empty() {
        return Vec::new();
    }
    if orig_mid.len().saturating_mul(edit_mid.len()) > MAX_DP_CELLS {
        return Vec::new();
    }

    let anchors = lcs_anchors(orig_mid, edit_mid);
    let mut out = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let mut oi = 0usize;
    let mut ei = 0usize;
    for (ai, aj) in anchors
        .into_iter()
        .chain(std::iter::once((orig_mid.len(), edit_mid.len())))
    {
        if oi < ai && ei < aj {
            if let Some(cand) = build_candidate(&orig_mid[oi..ai], &edit_mid[ei..aj], existing) {
                let key = (cand.from.to_lowercase(), cand.to.clone());
                if seen.insert(key) {
                    out.push(cand);
                }
            }
        }
        oi = ai + 1;
        ei = aj + 1;
    }

    out
}

#[derive(Clone, Copy)]
struct Token<'a> {
    core: &'a str,
    sentence_start: bool,
}

fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut sentence_start = true;
    for raw in text.split_whitespace() {
        let core = trim_outer_punct(raw);
        if !core.is_empty() {
            tokens.push(Token { core, sentence_start });
        }
        sentence_start = ends_sentence(raw);
    }
    tokens
}

fn trim_outer_punct(s: &str) -> &str {
    let s = s.trim_start_matches(|c: char| {
        matches!(
            c,
            '(' | '[' | '{' | '"' | '\'' | '“' | '”' | '‘' | '’' | ',' | ';' | ':' | '!' | '?'
        )
    });
    s.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '"' | '\'' | '“' | '”' | '‘'
                | '’'
        )
    })
}

fn ends_sentence(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches(|c: char| {
        matches!(c, ')' | ']' | '}' | '"' | '\'' | '”' | '’')
    });
    trimmed.ends_with(['.', '!', '?'])
}

/// Computes `(orig_idx, edit_idx)` pairs forming a longest common subsequence.
fn lcs_anchors(a: &[Token<'_>], b: &[Token<'_>]) -> Vec<(usize, usize)> {
    let m = a.len();
    let n = b.len();
    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];

    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * cols + j] = if a[i].core == b[j].core {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    let mut anchors = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if a[i].core == b[j].core {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    anchors
}

fn build_candidate(
    orig: &[Token<'_>],
    edit: &[Token<'_>],
    existing: &[ReplacementRule],
) -> Option<LearnCandidate> {
    if orig.is_empty()
        || edit.is_empty()
        || orig.len() > MAX_SPAN_WORDS
        || edit.len() > MAX_SPAN_WORDS
    {
        return None;
    }

    let from = orig.iter().map(|t| t.core).collect::<Vec<_>>().join(" ");
    let to = edit.iter().map(|t| t.core).collect::<Vec<_>>().join(" ");

    if from == to
        || from.chars().count() < 2
        || from.chars().count() > MAX_CANDIDATE_CHARS
        || to.chars().count() > MAX_CANDIDATE_CHARS
    {
        return None;
    }
    if !from.chars().any(char::is_alphanumeric) || !to.chars().any(char::is_alphanumeric) {
        return None;
    }

    // Reject spans where the source side is purely stopwords or purely numbers.
    if orig.iter().all(|t| is_stopword(t.core)) {
        return None;
    }
    if orig.iter().all(|t| is_numeric_token(t.core)) {
        return None;
    }

    // Reject identical case-folded strings unless casing changed on a proper noun or identifier.
    if from.to_lowercase() == to.to_lowercase()
        && !is_meaningful_casing_change(orig, edit)
    {
        return None;
    }

    if is_covered_by_existing(&from, existing) {
        return None;
    }

    Some(LearnCandidate {
        from,
        to,
        case_sensitive: false,
    })
}

fn is_stopword(word: &str) -> bool {
    let lower = word.to_lowercase();
    STOPWORDS.binary_search(&lower.as_str()).is_ok()
}

fn is_numeric_token(word: &str) -> bool {
    let has_digit = word.chars().any(|c| c.is_ascii_digit());
    has_digit
        && word
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '$' | '%' | '-' | '+'))
}

fn is_meaningful_casing_change(orig: &[Token<'_>], edit: &[Token<'_>]) -> bool {
    // Identifier/acronym casing: ALL-CAPS acronym (>= 2 alpha chars), internal uppercase
    // (camelCase / PascalCase / mixedCase like GitHub, iPhone, macOS, GraphQL), or
    // identifier punctuation/digits with changed casing.
    for tok in edit {
        if has_identifier_or_acronym_casing(tok.core) {
            return true;
        }
    }

    // Proper noun capitalization: at least one non-stopword newly capitalized,
    // excluding plain sentence-initial capitalization of a single word.
    for (idx, (o, e)) in orig.iter().zip(edit.iter()).enumerate() {
        if o.core == e.core || is_stopword(e.core) {
            continue;
        }
        let o_starts_upper = o.core.chars().next().is_some_and(char::is_uppercase);
        let e_starts_upper = e.core.chars().next().is_some_and(char::is_uppercase);
        if e_starts_upper && !o_starts_upper {
            let only_sentence_start = idx == 0 && o.sentence_start;
            if !only_sentence_start {
                return true;
            }
        }
    }

    false
}

fn has_identifier_or_acronym_casing(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };

    // Internal uppercase character (e.g. GitHub, iPhone, macOS, myVar, TypeScript).
    if chars.any(char::is_uppercase) {
        // Also covers ALL-CAPS acronyms of length >= 2 (e.g. API, SQL, LLM).
        return true;
    }

    // Identifier-shaped token with digits or code punctuation (e.g. V2, Foo_bar).
    let has_ident_marker = word
        .chars()
        .any(|c| c.is_ascii_digit() || matches!(c, '_' | '/' | ':' | '+' | '#'));
    first.is_uppercase() && has_ident_marker
}

fn is_covered_by_existing(from: &str, existing: &[ReplacementRule]) -> bool {
    let from_lower = from.to_lowercase();
    existing.iter().any(|rule| {
        rule.from.iter().any(|alias| {
            if rule.case_sensitive {
                alias == from
            } else {
                alias.to_lowercase() == from_lower
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn rule(from: &[&str], to: &str, case_sensitive: bool) -> ReplacementRule {
        ReplacementRule {
            from: from.iter().map(|s| (*s).to_string()).collect(),
            to: to.to_string(),
            case_sensitive,
        }
    }

    #[test]
    fn stopwords_array_is_sorted() {
        assert!(STOPWORDS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn extracts_single_word_substitution() {
        let cands = extract_candidates("Ask Boomik about it.", "Ask Bhoumik about it.", &[]);
        assert_eq!(
            cands,
            vec![LearnCandidate {
                from: "Boomik".into(),
                to: "Bhoumik".into(),
                case_sensitive: false,
            }]
        );
    }

    #[test]
    fn extracts_multi_word_substitutions_up_to_three_words() {
        let cands = extract_candidates(
            "Open insert dot rs and check post gres cue ell.",
            "Open insert.rs and check PostgreSQL.",
            &[],
        );
        // "insert dot rs" -> "insert.rs" (3 -> 1) is accepted.
        // "post gres cue ell" -> "PostgreSQL" (4 -> 1) exceeds 3 words and is rejected.
        assert_eq!(
            cands,
            vec![LearnCandidate {
                from: "insert dot rs".into(),
                to: "insert.rs".into(),
                case_sensitive: false,
            }]
        );

        let two_to_two = extract_candidates(
            "Deploy to cloud flare workers today.",
            "Deploy to Cloudflare Workers today.",
            &[],
        );
        assert_eq!(
            two_to_two,
            vec![LearnCandidate {
                from: "cloud flare workers".into(),
                to: "Cloudflare Workers".into(),
                case_sensitive: false,
            }]
        );
    }

    #[test]
    fn rejects_overly_long_spans_and_pure_insertions_or_deletions() {
        let long = extract_candidates(
            "one two three four five",
            "alpha beta gamma delta five",
            &[],
        );
        assert!(long.is_empty());

        let inserted = extract_candidates("hello world", "hello brave new world", &[]);
        assert!(inserted.is_empty());

        let deleted = extract_candidates("hello brave world", "hello world", &[]);
        assert!(deleted.is_empty());
    }

    #[test]
    fn rejects_stopwords_punctuation_whitespace_and_numbers() {
        // Stopwords-only edits
        assert!(extract_candidates("in the box", "on the box", &[]).is_empty());
        assert!(extract_candidates("he was there", "they were there", &[]).is_empty());
        assert!(extract_candidates("the server", "Kubernetes server", &[]).is_empty());

        // Punctuation / whitespace-only edits
        assert!(extract_candidates("hello world", "hello, world!", &[]).is_empty());
        assert!(extract_candidates("hello   world", "hello world", &[]).is_empty());

        // Numbers-only edits
        assert!(extract_candidates("Pay 500 dollars", "Pay 600 dollars", &[]).is_empty());
    }

    #[test]
    fn casing_filters_allow_identifiers_and_proper_nouns_but_skip_sentence_start() {
        // Plain sentence-start capitalization is skipped.
        assert!(extract_candidates("hello world", "Hello world", &[]).is_empty());
        // Lowercasing a word is skipped.
        assert!(extract_candidates("Ask Cadence", "Ask cadence", &[]).is_empty());

        // Identifiers / acronyms are allowed even at sentence start.
        assert_eq!(
            extract_candidates("github is up", "GitHub is up", &[]),
            vec![LearnCandidate {
                from: "github".into(),
                to: "GitHub".into(),
                case_sensitive: false,
            }]
        );
        assert_eq!(
            extract_candidates("api key", "API key", &[]),
            vec![LearnCandidate {
                from: "api".into(),
                to: "API".into(),
                case_sensitive: false,
            }]
        );
        assert_eq!(
            extract_candidates("use macos and graphql", "use macOS and GraphQL", &[]),
            vec![
                LearnCandidate {
                    from: "macos".into(),
                    to: "macOS".into(),
                    case_sensitive: false,
                },
                LearnCandidate {
                    from: "graphql".into(),
                    to: "GraphQL".into(),
                    case_sensitive: false,
                },
            ]
        );

        // Mid-sentence proper noun capitalization is allowed.
        assert_eq!(
            extract_candidates("ask cadence now", "ask Cadence now", &[]),
            vec![LearnCandidate {
                from: "cadence".into(),
                to: "Cadence".into(),
                case_sensitive: false,
            }]
        );
    }

    #[test]
    fn suppresses_duplicates_from_existing_rules_and_repeated_edits() {
        let existing = vec![
            rule(&["boomik"], "Bhoumik", false),
            rule(&["Go"], "Golang", true),
        ];

        // Case-insensitive existing rule suppresses "Boomik".
        assert!(extract_candidates("Ask Boomik.", "Ask Bhoumik.", &existing).is_empty());

        // Case-sensitive existing rule suppresses exact "Go" but not "go" if it weren't stopword;
        // test with a non-stopword case-sensitive rule.
        let cs = vec![rule(&["Rust"], "RustLang", true)];
        assert!(extract_candidates("Use Rust.", "Use RustLang.", &cs).is_empty());
        assert_eq!(extract_candidates("Use rust.", "Use RustLang.", &cs).len(), 1);

        // Repeated identical edits in the same transcript produce only one candidate.
        let dup = extract_candidates(
            "Ask Boomik and tell Boomik.",
            "Ask Bhoumik and tell Bhoumik.",
            &[],
        );
        assert_eq!(dup.len(), 1);
    }

    #[test]
    fn explicit_promotion_and_dismiss_tracking() {
        let mut dict = Dictionary::load(PathBuf::new());
        let mut state = LearnState::default();
        state.start("entry-1", "Ask Boomik about cube ctl.");
        state.draft = "Ask Bhoumik about kubectl.".into();

        let cands = state.candidates(dict.replacements());
        assert_eq!(cands.len(), 2);

        // Dismiss the first candidate; it stays hidden.
        state.dismiss(&cands[0]);
        assert!(state.is_dismissed(&cands[0]));
        let remaining = state.candidates(dict.replacements());
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].from, "cube ctl");
        assert_eq!(remaining[0].to, "kubectl");

        // Nothing is promoted until explicit confirmation.
        assert!(dict.replacements().is_empty());

        // Explicit promote adds rule to Dictionary and applies to future text.
        assert!(state.promote(&mut dict, &remaining[0]));
        assert!(!state.promote(&mut dict, &remaining[0])); // duplicate suppressed
        assert_eq!(dict.replacements().len(), 1);
        assert_eq!(dict.replace_words("run cube ctl get pods").text, "run kubectl get pods");

        // Now that it's in dict, candidates() no longer suggests it.
        assert!(state.candidates(dict.replacements()).is_empty());
    }

    #[test]
    fn history_entry_learn_candidates_uses_effective_text() {
        let mut entry = crate::history::HistoryEntry {
            text: "open insert dot rs".into(),
            ..Default::default()
        };
        assert_eq!(
            entry.learn_candidates("open insert.rs", &[]),
            vec![LearnCandidate {
                from: "insert dot rs".into(),
                to: "insert.rs".into(),
                case_sensitive: false,
            }]
        );

        entry.revision = Some(crate::history::Revision {
            raw_text: "check cube ctl".into(),
            text: "check cube ctl".into(),
            engine: "apple-speech".into(),
            language: Some("en".into()),
        });
        assert_eq!(
            entry.learn_candidates("check kubectl", &[]),
            vec![LearnCandidate {
                from: "cube ctl".into(),
                to: "kubectl".into(),
                case_sensitive: false,
            }]
        );
    }
}
