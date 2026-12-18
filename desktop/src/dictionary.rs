//! Custom dictionary replacements and voice-triggered snippet expansion.
//!
//! User rules live in `config_dir()/dictionary.toml`; transient workspace rules
//! can be layered on top via [`Dictionary::set_workspace_overlay`].

use std::cmp::Reverse;
use std::ffi::{c_char, c_int, c_long};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DictionaryConfig {
    pub replacements: Vec<ReplacementRule>,
    pub snippets: Vec<SnippetRule>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplacementRule {
    pub from: Vec<String>,
    pub to: String,
    pub case_sensitive: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnippetRule {
    pub trigger: String,
    pub body: String,
    pub prefix_required: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub text: String,
    pub matched_snippet: Option<String>,
    pub replacements_applied: usize,
}

#[derive(Clone, Debug)]
struct TerminalRule {
    from: String,
    to: String,
    case_sensitive: bool,
    is_user: bool,
    rule_idx: usize,
}

#[derive(Clone, Debug, Default)]
struct TrieNode {
    children: Vec<(char, usize)>,
    terminals: Vec<TerminalRule>,
}

#[derive(Clone, Debug, Default)]
struct ReplacementMatcher {
    nodes: Vec<TrieNode>,
}

impl ReplacementMatcher {
    fn build(user_rules: &[ReplacementRule], overlay_rules: &[ReplacementRule]) -> Self {
        let mut nodes = vec![TrieNode::default()];

        let mut insert = |rule: &ReplacementRule, is_user: bool, rule_idx: usize| {
            for alias in &rule.from {
                if alias.is_empty() {
                    continue;
                }
                let mut cur = 0usize;
                for lc in alias.chars().flat_map(|c| c.to_lowercase()) {
                    cur = match nodes[cur].children.binary_search_by_key(&lc, |(ch, _)| *ch) {
                        Ok(pos) => nodes[cur].children[pos].1,
                        Err(pos) => {
                            let next = nodes.len();
                            nodes.push(TrieNode::default());
                            nodes[cur].children.insert(pos, (lc, next));
                            next
                        }
                    };
                }
                nodes[cur].terminals.push(TerminalRule {
                    from: alias.clone(),
                    to: rule.to.clone(),
                    case_sensitive: rule.case_sensitive,
                    is_user,
                    rule_idx,
                });
            }
        };

        for (idx, rule) in user_rules.iter().enumerate() {
            insert(rule, true, idx);
        }
        for (idx, rule) in overlay_rules.iter().enumerate() {
            insert(rule, false, idx);
        }

        for node in &mut nodes {
            if node.terminals.len() > 1 {
                // User rules precede overlay rules; earlier rules win ties.
                node.terminals
                    .sort_by_key(|t| (!t.is_user, t.rule_idx, !t.case_sensitive));
            }
        }

        Self { nodes }
    }

    fn apply(&self, text: &str) -> (String, usize) {
        if self.nodes.len() <= 1 || text.is_empty() {
            return (text.to_string(), 0);
        }

        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let n = chars.len();
        let mut out = String::with_capacity(text.len());
        let mut replacements_applied = 0usize;
        let mut ci = 0usize;

        while ci < n {
            let left_ok = ci == 0 || !chars[ci - 1].1.is_alphanumeric();
            if left_ok {
                if let Some((end_ci, replacement)) = self.longest_match(text, &chars, ci) {
                    out.push_str(replacement);
                    replacements_applied += 1;
                    ci = end_ci;
                    continue;
                }
            }
            out.push(chars[ci].1);
            ci += 1;
        }

        (out, replacements_applied)
    }

    fn longest_match<'a>(
        &'a self,
        text: &str,
        chars: &[(usize, char)],
        start_ci: usize,
    ) -> Option<(usize, &'a str)> {
        struct Candidate<'a> {
            end_ci: usize,
            is_user: bool,
            rule_idx: usize,
            rep: &'a str,
        }

        let n = chars.len();
        let start_byte = chars[start_ci].0;
        let mut node_idx = 0usize;
        let mut best: Option<Candidate<'a>> = None;

        for j in start_ci..n {
            for lc in chars[j].1.to_lowercase() {
                let children = &self.nodes[node_idx].children;
                let Ok(pos) = children.binary_search_by_key(&lc, |(ch, _)| *ch) else {
                    return best.map(|b| (b.end_ci, b.rep));
                };
                node_idx = children[pos].1;
            }

            let end_ci = j + 1;
            let terminals = &self.nodes[node_idx].terminals;
            if terminals.is_empty() {
                continue;
            }
            let right_ok = end_ci == n || !chars[end_ci].1.is_alphanumeric();
            if !right_ok {
                continue;
            }

            let end_byte = if end_ci < n { chars[end_ci].0 } else { text.len() };
            let slice = &text[start_byte..end_byte];
            for term in terminals {
                if term.case_sensitive && slice != term.from {
                    continue;
                }
                let take = match &best {
                    None => true,
                    Some(b) => {
                        end_ci > b.end_ci
                            || (end_ci == b.end_ci
                                && (term.is_user, Reverse(term.rule_idx)) > (b.is_user, Reverse(b.rule_idx)))
                    }
                };
                if take {
                    best = Some(Candidate {
                        end_ci,
                        is_user: term.is_user,
                        rule_idx: term.rule_idx,
                        rep: term.to.as_str(),
                    });
                }
                // Terminals at this node are already ordered highest-priority first.
                break;
            }
        }

        best.map(|b| (b.end_ci, b.rep))
    }
}

pub struct Dictionary {
    path: PathBuf,
    config: DictionaryConfig,
    workspace_overlay: Vec<ReplacementRule>,
    matcher: ReplacementMatcher,
    dirty: bool,
    file_stamp: Option<(Option<SystemTime>, u64)>,
}

impl Dictionary {
    #[cfg(target_arch = "wasm32")]
    pub fn in_memory(config: DictionaryConfig) -> Self {
        let matcher = ReplacementMatcher::build(&config.replacements, &[]);
        Self { config, matcher, path: PathBuf::new(), workspace_overlay: Vec::new(), dirty: false, file_stamp: None }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn default_path() -> PathBuf {
        crate::config_dir().join("dictionary.toml")
    }

    pub fn load(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (config, file_stamp) = read_config(&path);
        let matcher = ReplacementMatcher::build(&config.replacements, &[]);
        Self {
            path,
            config,
            workspace_overlay: Vec::new(),
            matcher,
            dirty: false,
            file_stamp,
        }
    }

    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Never replace a file we couldn't read: our in-memory copy would be empty, so saving would wipe it.
        if let Ok(raw) = std::fs::read_to_string(&self.path) {
            if let Err(err) = toml::from_str::<DictionaryConfig>(&raw) {
                anyhow::bail!("{} has an error, fix it first: {}", self.path.display(), err.message());
            }
        }
        let body = toml::to_string_pretty(&self.config)?;
        let tmp = self.path.with_extension("toml.tmp");
        std::fs::write(&tmp, body)?;
        std::fs::rename(tmp, &self.path)?;
        Ok(())
    }

    pub fn reload_if_changed(&mut self) -> bool {
        let current_stamp = stat_stamp(&self.path);
        if current_stamp == self.file_stamp {
            return false;
        }
        let (config, stamp) = read_config(&self.path);
        self.config = config;
        self.file_stamp = stamp;
        self.dirty = true;
        true
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn config(&self) -> &DictionaryConfig {
        &self.config
    }

    pub fn replacements(&self) -> &[ReplacementRule] {
        &self.config.replacements
    }

    pub fn snippets(&self) -> &[SnippetRule] {
        &self.config.snippets
    }

    pub fn workspace_overlay(&self) -> &[ReplacementRule] {
        &self.workspace_overlay
    }

    pub fn add_replacement(&mut self, from: Vec<String>, to: String, case_sensitive: bool) {
        self.config.replacements.push(ReplacementRule { from, to, case_sensitive });
        self.dirty = true;
    }

    pub fn remove_replacement(&mut self, idx: usize) -> Option<ReplacementRule> {
        if idx >= self.config.replacements.len() {
            return None;
        }
        let removed = self.config.replacements.remove(idx);
        self.dirty = true;
        Some(removed)
    }

    pub fn add_snippet(&mut self, trigger: String, body: String, prefix_required: bool) {
        self.config.snippets.push(SnippetRule { trigger, body, prefix_required });
        self.dirty = true;
    }

    pub fn remove_snippet(&mut self, idx: usize) -> Option<SnippetRule> {
        if idx >= self.config.snippets.len() {
            return None;
        }
        Some(self.config.snippets.remove(idx))
    }

    pub fn set_workspace_overlay(&mut self, rules: Vec<ReplacementRule>) {
        self.workspace_overlay = rules;
        self.dirty = true;
    }

    pub fn clear_workspace_overlay(&mut self) {
        if !self.workspace_overlay.is_empty() {
            self.workspace_overlay.clear();
            self.dirty = true;
        }
    }

    /// Deduplicated replacement targets (`to`) from user rules then workspace overlay,
    /// capped at `max_terms.min(64)` terms and 48 chars each. Never includes snippet bodies.
    pub fn bias_terms(&self, max_terms: usize) -> Vec<String> {
        const MAX_BIAS_TERMS: usize = 64;
        const MAX_TERM_CHARS: usize = 48;
        let limit = max_terms.min(MAX_BIAS_TERMS);
        if limit == 0 {
            return Vec::new();
        }
        let mut seen = std::collections::HashSet::with_capacity(limit);
        let mut out = Vec::new();
        for rule in self.config.replacements.iter().chain(self.workspace_overlay.iter()) {
            let term = rule.to.trim();
            if term.is_empty()
                || term.chars().count() > MAX_TERM_CHARS
                || term.chars().any(char::is_control)
            {
                continue;
            }
            if seen.insert(term.to_lowercase()) {
                out.push(term.to_string());
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn apply(&mut self, text: &str, clipboard_text: Option<&str>) -> ApplyOutcome {
        if let Some(snippet) = self.match_snippet(text) {
            let (date, time) = local_date_time();
            return ApplyOutcome {
                text: expand_snippet_body(&snippet.body, clipboard_text, &date, &time),
                matched_snippet: Some(snippet.trigger.clone()),
                replacements_applied: 0,
            };
        }

        self.replace_words(text)
    }

    /// No snippets or clipboard access for return-only requests and retries.
    pub fn replace_words(&mut self, text: &str) -> ApplyOutcome {
        if self.dirty {
            self.matcher = ReplacementMatcher::build(&self.config.replacements, &self.workspace_overlay);
            self.dirty = false;
        }

        let (text, replacements_applied) = self.matcher.apply(text);
        ApplyOutcome { text, matched_snippet: None, replacements_applied }
    }

    pub(crate) fn match_snippet(&self, text: &str) -> Option<&SnippetRule> {
        if self.config.snippets.is_empty() {
            return None;
        }
        let phrase = normalize_utterance(text);
        if phrase.is_empty() {
            return None;
        }
        self.config.snippets.iter().find(|rule| {
            let trigger = normalize_phrase(&rule.trigger);
            if trigger.is_empty() {
                return false;
            }
            if rule.prefix_required {
                phrase
                    .strip_prefix("insert ")
                    .or_else(|| phrase.strip_prefix("snippet "))
                    .is_some_and(|rest| rest.trim_matches(is_outer_punct) == trigger)
            } else {
                phrase == trigger
            }
        })
    }
}

fn stat_stamp(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    std::fs::metadata(path).ok().map(|m| (m.modified().ok(), m.len()))
}

fn read_config(path: &Path) -> (DictionaryConfig, Option<(Option<SystemTime>, u64)>) {
    let stamp = stat_stamp(path);
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (DictionaryConfig::default(), stamp);
    };
    match toml::from_str::<DictionaryConfig>(&raw) {
        Ok(cfg) => (cfg, stamp),
        Err(err) => {
            eprintln!("dictionary: failed to parse {}: {err}", path.display());
            (DictionaryConfig::default(), stamp)
        }
    }
}

fn is_outer_punct(c: char) -> bool {
    c.is_whitespace() || matches!(c, '.' | ',' | '!' | '?' | '"' | '\'' | '“' | '”' | '‘' | '’')
}

fn normalize_phrase(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .trim_matches(is_outer_punct)
        .to_string()
}

fn normalize_utterance(text: &str) -> String {
    let normalized = normalize_phrase(text);
    for prefix in ["hey cadence", "cadence"] {
        if let Some(rest) = normalized.strip_prefix(prefix) {
            if rest.starts_with(|c: char| c.is_whitespace() || c == ',' || c == ':') {
                return rest
                    .trim_start_matches(|c: char| is_outer_punct(c) || c == ':')
                    .trim_matches(is_outer_punct)
                    .to_string();
            }
        }
    }
    normalized
}

pub(crate) fn expand_snippet_body(body: &str, clipboard_text: Option<&str>, date: &str, time: &str) -> String {
    body.replace("{{date}}", date)
        .replace("{{iso_date}}", date)
        .replace("{{time}}", time)
        .replace("{{clipboard}}", clipboard_text.unwrap_or(""))
}

/// Returns local `(YYYY-MM-DD, HH:MM)` without external date crates.
fn local_date_time() -> (String, String) {
    #[cfg(unix)]
    if let Some(dt) = unix_local_date_time() {
        return dt;
    }
    #[cfg(windows)]
    if let Some(dt) = windows_local_date_time() {
        return dt;
    }
    utc_date_time_fallback()
}

#[cfg(unix)]
fn unix_local_date_time() -> Option<(String, String)> {
    #[repr(C)]
    struct Tm {
        tm_sec: c_int,
        tm_min: c_int,
        tm_hour: c_int,
        tm_mday: c_int,
        tm_mon: c_int,
        tm_year: c_int,
        tm_wday: c_int,
        tm_yday: c_int,
        tm_isdst: c_int,
        tm_gmtoff: c_long,
        tm_zone: *const c_char,
    }

    unsafe extern "C" {
        fn localtime_r(timep: *const c_long, result: *mut Tm) -> *mut Tm;
    }

    let secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let timep = c_long::try_from(secs).ok()?;
    let mut out = std::mem::MaybeUninit::<Tm>::zeroed();
    let ptr = unsafe { localtime_r(&timep, out.as_mut_ptr()) };
    if ptr.is_null() {
        return None;
    }
    let tm = unsafe { out.assume_init() };
    Some((
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday),
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
    ))
}

#[cfg(windows)]
fn windows_local_date_time() -> Option<(String, String)> {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }

    let mut st = std::mem::MaybeUninit::<SystemTimeWin>::zeroed();
    unsafe { GetLocalTime(st.as_mut_ptr()) };
    let st = unsafe { st.assume_init() };
    Some((
        format!("{:04}-{:02}-{:02}", st.year, st.month, st.day),
        format!("{:02}:{:02}", st.hour, st.minute),
    ))
}

fn utc_date_time_fallback() -> (String, String) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let hour = day_secs / 3600;
    let min = (day_secs % 3600) / 60;

    // Howard Hinnant's civil-from-days conversion.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    (format!("{year:04}-{m:02}-{d:02}"), format!("{hour:02}:{min:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cadence-dict-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("dictionary.toml")
    }

    #[test]
    fn loads_defaults_on_missing_or_corrupt_toml_and_saves_round_trip() {
        let path = temp_path("roundtrip");
        let mut dict = Dictionary::load(&path);
        assert!(dict.replacements().is_empty());
        assert!(dict.snippets().is_empty());

        dict.add_replacement(vec!["cadence".into()], "Cadence".into(), false);
        dict.add_snippet("my email".into(), "hi@cadence.dev".into(), false);
        dict.save().unwrap();

        let reloaded = Dictionary::load(&path);
        assert_eq!(reloaded.replacements().len(), 1);
        assert_eq!(reloaded.snippets().len(), 1);

        std::fs::write(&path, b"replacements = [broken toml").unwrap();
        let corrupt = Dictionary::load(&path);
        assert!(corrupt.replacements().is_empty());
        assert!(corrupt.snippets().is_empty());
        // Learning a correction must not overwrite the file the user still has to fix.
        let mut corrupt = corrupt;
        corrupt.add_replacement(vec!["x".into()], "y".into(), false);
        assert!(corrupt.save().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"replacements = [broken toml");

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn reload_if_changed_picks_up_disk_edits() {
        let path = temp_path("reload");
        let mut dict = Dictionary::load(&path);
        assert!(!dict.reload_if_changed());

        std::fs::write(
            &path,
            r#"
[[replacements]]
from = ["foo"]
to = "bar"
case_sensitive = false
"#,
        )
        .unwrap();
        assert!(dict.reload_if_changed());
        assert!(!dict.reload_if_changed());
        assert_eq!(dict.apply("say foo", None).text, "say bar");

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn word_boundaries_respect_unicode_and_punctuation() {
        let path = temp_path("boundaries");
        let mut dict = Dictionary::load(&path);
        dict.add_replacement(vec!["api".into()], "API".into(), false);
        dict.add_replacement(vec!["café".into()], "Café".into(), false);
        dict.add_replacement(vec!["c++".into()], "C++".into(), false);

        // Should NOT replace inside alphanumeric words.
        assert_eq!(dict.apply("rapidly capitalize apiary", None).text, "rapidly capitalize apiary");
        assert_eq!(dict.apply("cafébar", None).text, "cafébar");
        assert_eq!(dict.apply("c++20", None).text, "c++20");

        // Should replace at punctuation and whitespace boundaries.
        let out = dict.apply("Use the api, visit le café! Also c++.", None);
        assert_eq!(out.text, "Use the API, visit le Café! Also C++.");
        assert_eq!(out.replacements_applied, 3);

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn overlapping_rules_prefer_longest_match_and_case_sensitivity() {
        let path = temp_path("overlap");
        let mut dict = Dictionary::load(&path);
        dict.add_replacement(vec!["new".into()], "OLD".into(), false);
        dict.add_replacement(vec!["new york".into()], "NYC".into(), false);
        dict.add_replacement(vec!["new york city".into()], "Manhattan".into(), false);
        dict.add_replacement(vec!["Go".into()], "Golang".into(), true);

        let out = dict.apply("go to new york city, not new york or new jersey", None);
        assert_eq!(out.text, "go to Manhattan, not NYC or OLD jersey");
        assert_eq!(out.replacements_applied, 3);

        let cs = dict.apply("Go now", None);
        assert_eq!(cs.text, "Golang now");

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn user_rules_take_precedence_over_workspace_overlay() {
        let path = temp_path("overlay");
        let mut dict = Dictionary::load(&path);
        dict.add_replacement(vec!["cadence".into()], "CadenceUser".into(), false);
        dict.set_workspace_overlay(vec![
            ReplacementRule { from: vec!["cadence".into()], to: "CadenceWorkspace".into(), case_sensitive: false },
            ReplacementRule { from: vec!["insert dot rs".into()], to: "insert.rs".into(), case_sensitive: false },
        ]);

        let out = dict.apply("edit insert dot rs in cadence", None);
        assert_eq!(out.text, "edit insert.rs in CadenceUser");
        assert_eq!(out.replacements_applied, 2);

        dict.clear_workspace_overlay();
        let after = dict.apply("edit insert dot rs in cadence", None);
        assert_eq!(after.text, "edit insert dot rs in CadenceUser");

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn return_only_applies_vocabulary_without_expanding_a_matching_snippet() {
        let mut dict = Dictionary::load(std::path::PathBuf::new());
        dict.add_snippet("hello".into(), "{{clipboard}}".into(), false);
        dict.add_replacement(vec!["hello".into()], "Hello!".into(), false);
        assert_eq!(dict.apply("hello", Some("private")).text, "private");
        assert_eq!(dict.replace_words("hello").text, "Hello!");
        assert!(dict.replace_words("hello").matched_snippet.is_none());
    }

    #[test]
    fn snippet_matching_prefixes_and_variables() {
        let path = temp_path("snippets");
        let mut dict = Dictionary::load(&path);
        dict.add_replacement(vec!["date".into()], "SHOULD_NOT_APPLY".into(), false);
        dict.add_snippet(
            "standup note".into(),
            "Date: {{date}} / {{iso_date}} @ {{time}} -> {{clipboard}}".into(),
            false,
        );
        dict.add_snippet(
            "signature".into(),
            "Best, {{clipboard}}".into(),
            true,
        );

        let (expected_date, expected_time) = local_date_time();

        let exact = dict.apply("  Hey Cadence, standup note!  ", Some("PR #42"));
        assert_eq!(exact.matched_snippet.as_deref(), Some("standup note"));
        assert_eq!(exact.replacements_applied, 0);
        assert_eq!(exact.text, format!("Date: {expected_date} / {expected_date} @ {expected_time} -> PR #42"));

        // prefix_required = true: bare utterance must NOT match snippet.
        let bare = dict.apply("signature", Some("Alice"));
        assert_eq!(bare.matched_snippet, None);
        assert_eq!(bare.text, "signature");

        // prefix_required = true: "insert <trigger>" and "snippet <trigger>" match, even with wake prefix.
        let inserted = dict.apply("Cadence: insert signature.", Some("Alice"));
        assert_eq!(inserted.matched_snippet.as_deref(), Some("signature"));
        assert_eq!(inserted.text, "Best, Alice");

        let snippet_pref = dict.apply("snippet signature", None);
        assert_eq!(snippet_pref.matched_snippet.as_deref(), Some("signature"));
        assert_eq!(snippet_pref.text, "Best, ");

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn add_and_remove_rules_and_snippets() {
        let path = temp_path("crud");
        let mut dict = Dictionary::load(&path);
        dict.add_replacement(vec!["a".into()], "b".into(), false);
        dict.add_snippet("s".into(), "body".into(), false);

        assert_eq!(dict.remove_replacement(5), None);
        assert_eq!(dict.remove_snippet(5), None);
        assert!(dict.remove_replacement(0).is_some());
        assert!(dict.remove_snippet(0).is_some());
        assert_eq!(dict.apply("a", None).text, "a");
        assert_eq!(dict.apply("s", None).matched_snippet, None);

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn performance_under_one_ms_for_thousand_rules() {
        let path = temp_path("perf");
        let mut dict = Dictionary::load(&path);
        for i in 0..1000 {
            dict.add_replacement(
                vec![format!("spoken term {i}"), format!("alias_{i}")],
                format!("ReplacedTerm{i}"),
                false,
            );
        }
        // Prime matcher (as happens in normal app usage after load).
        let _ = dict.apply("warmup", None);

        let input = "Please update spoken term 42 and alias_999 before deploying spoken term 7 to staging with some extra words that do not match anything at all in the dictionary.";
        let start = Instant::now();
        let out = dict.apply(input, None);
        let elapsed = start.elapsed();

        assert_eq!(out.replacements_applied, 3);
        assert!(out.text.contains("ReplacedTerm42"));
        assert!(out.text.contains("ReplacedTerm999"));
        assert!(out.text.contains("ReplacedTerm7"));
        assert!(elapsed.as_secs_f64() < 0.001, "apply took {elapsed:?} for 1000 rules");

        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn bias_terms_dedupes_caps_and_excludes_snippets() {
        let mut dict = Dictionary::load(PathBuf::new());
        dict.add_replacement(vec!["shivan".into()], "  Siobhan  ".into(), false);
        dict.add_replacement(vec!["win".into()], "Nguyen".into(), false);
        dict.add_replacement(vec!["dup".into()], "siobhan".into(), false);
        dict.add_replacement(vec!["empty".into()], "   ".into(), false);
        dict.add_replacement(vec!["ctrl".into()], "line1\nline2".into(), false);
        dict.add_replacement(vec!["long".into()], "a".repeat(49), false);
        dict.add_replacement(vec!["exact48".into()], "b".repeat(48), false);
        dict.add_snippet("my sig".into(), "SecretSnippetBody".into(), false);
        dict.set_workspace_overlay(vec![
            ReplacementRule { from: vec!["nguyen".into()], to: "nguyen".into(), case_sensitive: false },
            ReplacementRule { from: vec!["parse config".into()], to: "parse_config".into(), case_sensitive: false },
        ]);

        let terms = dict.bias_terms(64);
        assert_eq!(terms, vec!["Siobhan", "Nguyen", &"b".repeat(48), "parse_config"]);
        assert!(dict.bias_terms(0).is_empty());
        assert_eq!(dict.bias_terms(2), vec!["Siobhan", "Nguyen"]);

        // Hard cap at 64 even when caller asks for more.
        let mut big = Dictionary::load(PathBuf::new());
        for i in 0..80 {
            big.add_replacement(vec![format!("k{i}")], format!("Term{i}"), false);
        }
        assert_eq!(big.bias_terms(100).len(), 64);
    }
}
