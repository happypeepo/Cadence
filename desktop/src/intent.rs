//! Natural voice-command intent classification and calibrated confirmation gating.
//!
//! Provides two `IntentClassifier` backends behind a single safety-gated pipeline:
//! - [`LexicalIntentClassifier`]: zero-download, deterministic natural-phrasing scorer supporting
//!   conversational English paraphrases and multilingual command hints without intercepting
//!   ordinary dictation.
//! - [`OnnxIntentClassifier`]: optional local int8 ONNX sequence classifier via `ort` (e.g. a
//!   user-supplied Laya int8 ONNX export) with temperature-calibrated softmax and graceful fallback
//!   when no model is installed.
//!
//! # Safety Invariants
//! 1. **Dictation safety guard:** utterances longer than [`DEFAULT_MAX_COMMAND_WORDS`] words (or
//!    [`DEFAULT_MAX_COMMAND_CJK_CHARS`] CJK characters), multi-sentence utterances, negated
//!    phrases (e.g. "don't delete that"), or sentence-joining prose are rejected before
//!    classification.
//! 2. **Destructive command invariant:** destructive intents (`Command::Send`,
//!    `Command::DeleteThat`, and `Command::Undo` when `RiskPolicy::undo_is_destructive` is enabled)
//!    NEVER return [`Verdict::Act`] automatically — even at `confidence == 1.0`, they return
//!    [`Verdict::Confirm`] until explicitly confirmed via [`PendingConfirmation`].
//!
//! # Integration Hooks (for `settings.rs` and `session.rs`)
//!
//! ## `desktop/src/settings.rs` (opt-in defaults)
//! Add opt-in fields to `Settings` (defaulting to private/safe off-states):
//! ```ignore
//! pub natural_commands: bool,              // default: false (opt-in)
//! pub intent_confirm_undo: bool,           // default: true (treat Undo as destructive)
//! pub intent_thresholds: crate::intent::ConfidenceThresholds, // default: 0.85 / 0.55
//! pub intent_model_path: Option<String>,   // default: None (uses intent::find_model_path)
//! ```
//!
//! ## `desktop/src/session.rs` (utterance completion & confirmation lifecycle)
//! 1. Store `pending_confirmation: Option<crate::intent::PendingConfirmation>` and an optional
//!    cached `intent_classifier: crate::intent::HybridIntentClassifier` on `Cadence`.
//! 2. Clear `self.pending_confirmation = None` whenever a recording is cancelled or settings
//!    disable `commands`.
//! 3. In `session.rs` where `commands::parse_with_options(...)` is called:
//!    ```ignore
//!    // (a) Resolve any active pending confirmation first.
//!    if let Some(pending) = self.pending_confirmation.take() {
//!        match pending.handle_reply(&last.text, s.language.as_deref(), Instant::now()) {
//!            ConfirmationOutcome::Confirmed(cmd) => { /* execute cmd; command = true; */ }
//!            ConfirmationOutcome::Cancelled => {
//!                self.notch_message("Cancelled");
//!                command = true;
//!            }
//!            ConfirmationOutcome::Expired | ConfirmationOutcome::Unrelated => {
//!                // Fall through to normal command/dictation processing.
//!            }
//!        }
//!    }
//!
//!    // (b) Classify with exact + optional natural intent classifier behind ConfidenceGate.
//!    let gate = ConfidenceGate::new(
//!        self.settings.intent_thresholds,
//!        RiskPolicy { undo_is_destructive: self.settings.intent_confirm_undo },
//!    );
//!    let clf: Option<&dyn IntentClassifier> =
//!        self.settings.natural_commands.then_some(&self.intent_classifier as &dyn IntentClassifier);
//!    if let Some(decision) = commands::parse_with_intent(
//!        &last.text,
//!        s.language.as_deref(),
//!        &self.settings.custom_commands,
//!        clf,
//!        &gate,
//!    ) {
//!        match decision.verdict {
//!            Verdict::Act => { /* execute safe decision.command; command = true; */ }
//!            Verdict::Confirm => {
//!                if let Some(pending) = decision.into_pending(Instant::now(), DEFAULT_CONFIRM_TTL) {
//!                    self.notch_message(&pending.prompt_text());
//!                    self.pending_confirmation = Some(pending);
//!                    command = true;
//!                }
//!            }
//!            Verdict::Drop => { /* fall through to normal dictation */ }
//!        }
//!    }
//!    ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};

use crate::commands::{self, Command};

pub const MODEL_FILENAME: &str = "intent_int8.onnx";
pub const CONFIG_FILENAME: &str = "intent_config.json";
pub const DEFAULT_ACT_THRESHOLD: f32 = 0.85;
pub const DEFAULT_CONFIRM_THRESHOLD: f32 = 0.55;
pub const DEFAULT_CONFIRM_TTL: Duration = Duration::from_secs(8);
pub const DEFAULT_MAX_COMMAND_WORDS: usize = 8;
pub const DEFAULT_MAX_COMMAND_CJK_CHARS: usize = 16;

/// Calibrated confidence thresholds controlling `Act` vs `Confirm` vs `Drop`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfidenceThresholds {
    pub act: f32,
    pub confirm: f32,
}

impl Default for ConfidenceThresholds {
    fn default() -> Self {
        Self {
            act: DEFAULT_ACT_THRESHOLD,
            confirm: DEFAULT_CONFIRM_THRESHOLD,
        }
    }
}

impl ConfidenceThresholds {
    /// Returns a validated copy clamped to `[0.0, 1.0]` with `act >= confirm`.
    pub fn sanitized(self) -> Self {
        let confirm = if self.confirm.is_finite() {
            self.confirm.clamp(0.0, 1.0)
        } else {
            DEFAULT_CONFIRM_THRESHOLD
        };
        let act = if self.act.is_finite() {
            self.act.clamp(0.0, 1.0)
        } else {
            DEFAULT_ACT_THRESHOLD
        };
        Self {
            act: act.max(confirm),
            confirm,
        }
    }
}

/// Action verdict produced by the calibrated confidence gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// Execute immediately without prompting (never returned for destructive intents).
    Act,
    /// Hold in [`PendingConfirmation`] until the user explicitly confirms or cancels.
    Confirm,
    /// Confidence too low or rejected; treat utterance as ordinary dictation.
    Drop,
}

/// Risk classification for a spoken command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntentRisk {
    Safe,
    Destructive,
}

/// Policy configuring which borderline commands are treated as destructive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RiskPolicy {
    /// Whether `Command::Undo` requires explicit confirmation. Defaults to `true`.
    pub undo_is_destructive: bool,
}

impl Default for RiskPolicy {
    fn default() -> Self {
        Self {
            undo_is_destructive: true,
        }
    }
}

/// Classifies a command's risk level under `policy`.
///
/// `Send` and `DeleteThat` are ALWAYS [`IntentRisk::Destructive`].
pub fn classify_risk(command: &Command, policy: RiskPolicy) -> IntentRisk {
    match command {
        Command::Send | Command::DeleteThat => IntentRisk::Destructive,
        Command::Undo if policy.undo_is_destructive => IntentRisk::Destructive,
        Command::Undo
        | Command::NewLine
        | Command::NewParagraph
        | Command::SelectLastSentence
        | Command::CapitalizeThat
        | Command::StopListening
        | Command::SwitchLanguage(_) => IntentRisk::Safe,
    }
}

/// Calibrated verdict decision for `(confidence, risk, thresholds)`.
///
/// Invariant: [`IntentRisk::Destructive`] NEVER returns [`Verdict::Act`], even at
/// `confidence == 1.0`.
pub fn decide_verdict(
    confidence: f32,
    risk: IntentRisk,
    thresholds: ConfidenceThresholds,
) -> Verdict {
    if !confidence.is_finite() {
        return Verdict::Drop;
    }
    let t = thresholds.sanitized();
    let c = confidence.clamp(0.0, 1.0);
    if c < t.confirm {
        Verdict::Drop
    } else if risk == IntentRisk::Destructive {
        Verdict::Confirm
    } else if c >= t.act {
        Verdict::Act
    } else {
        Verdict::Confirm
    }
}

/// Combines [`ConfidenceThresholds`] and [`RiskPolicy`] to gate command execution.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConfidenceGate {
    pub thresholds: ConfidenceThresholds,
    pub risk_policy: RiskPolicy,
}

impl ConfidenceGate {
    pub fn new(thresholds: ConfidenceThresholds, risk_policy: RiskPolicy) -> Self {
        Self {
            thresholds,
            risk_policy,
        }
    }

    pub fn evaluate(&self, command: &Command, confidence: f32) -> (Verdict, IntentRisk) {
        let risk = classify_risk(command, self.risk_policy);
        let verdict = decide_verdict(confidence, risk, self.thresholds);
        (verdict, risk)
    }
}

/// Origin of a command prediction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntentSource {
    Exact,
    Lexical,
    Onnx,
}

/// Raw classifier output prior to confidence gating.
#[derive(Clone, Debug, PartialEq)]
pub struct IntentPrediction {
    pub command: Command,
    pub confidence: f32,
    pub source: IntentSource,
}

/// Final gated decision returned by [`commands::parse_with_intent`].
#[derive(Clone, Debug, PartialEq)]
pub struct IntentDecision {
    pub command: Command,
    pub confidence: f32,
    pub risk: IntentRisk,
    pub verdict: Verdict,
    pub source: IntentSource,
}

impl IntentDecision {
    pub fn is_act(&self) -> bool {
        self.verdict == Verdict::Act
    }

    pub fn is_confirm(&self) -> bool {
        self.verdict == Verdict::Confirm
    }

    pub fn is_drop(&self) -> bool {
        self.verdict == Verdict::Drop
    }

    /// Converts a `Verdict::Confirm` decision into a [`PendingConfirmation`].
    pub fn into_pending(self, now: Instant, ttl: Duration) -> Option<PendingConfirmation> {
        (self.verdict == Verdict::Confirm).then(|| {
            PendingConfirmation::new(self.command, self.confidence, self.risk, now, ttl)
        })
    }
}

/// Outcome of resolving a [`PendingConfirmation`] against a follow-up reply or clock tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmationOutcome {
    Confirmed(Command),
    Cancelled,
    Expired,
    Unrelated,
}

/// A gated command waiting for explicit user confirmation before expiry.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingConfirmation {
    pub command: Command,
    pub confidence: f32,
    pub risk: IntentRisk,
    pub created_at: Instant,
    pub ttl: Duration,
}

impl PendingConfirmation {
    pub fn new(
        command: Command,
        confidence: f32,
        risk: IntentRisk,
        created_at: Instant,
        ttl: Duration,
    ) -> Self {
        Self {
            command,
            confidence,
            risk,
            created_at,
            ttl,
        }
    }

    pub fn with_default_ttl(
        command: Command,
        confidence: f32,
        risk: IntentRisk,
        created_at: Instant,
    ) -> Self {
        Self::new(command, confidence, risk, created_at, DEFAULT_CONFIRM_TTL)
    }

    /// Returns `true` once `now` reaches or passes `created_at + ttl`.
    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created_at) >= self.ttl
    }

    pub fn remaining(&self, now: Instant) -> Duration {
        self.ttl
            .saturating_sub(now.saturating_duration_since(self.created_at))
    }

    /// Short prompt string suitable for the notch or status note.
    pub fn prompt_text(&self) -> String {
        let name = commands::label(&self.command);
        let short = name.strip_prefix("command: ").unwrap_or(&name);
        format!("Confirm \"{short}\"? Say confirm or cancel.")
    }

    /// Programmatic explicit confirmation (e.g. UI button or hotkey).
    pub fn confirm(&self, now: Instant) -> ConfirmationOutcome {
        if self.is_expired(now) {
            ConfirmationOutcome::Expired
        } else {
            ConfirmationOutcome::Confirmed(self.command.clone())
        }
    }

    /// Programmatic explicit cancellation.
    pub fn cancel(&self) -> ConfirmationOutcome {
        ConfirmationOutcome::Cancelled
    }

    /// Evaluates a spoken reply against explicit confirm/cancel phrases.
    ///
    /// Long or unrelated utterances return [`ConfirmationOutcome::Unrelated`] so ordinary
    /// dictation can never accidentally confirm a pending destructive command.
    pub fn handle_reply(
        &self,
        utterance: &str,
        active_lang: Option<&str>,
        now: Instant,
    ) -> ConfirmationOutcome {
        if self.is_expired(now) {
            return ConfirmationOutcome::Expired;
        }
        let raw_phrase = commands::normalize_phrase(utterance);
        // Strip pause commas that ASR frequently inserts (e.g. "Yes, confirm!" -> "yes confirm").
        let phrase = raw_phrase
            .replace([',', '،', '、', '，'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if phrase.is_empty() {
            return ConfirmationOutcome::Unrelated;
        }
        if is_cancel_reply(&phrase, active_lang) {
            return ConfirmationOutcome::Cancelled;
        }
        if is_confirm_reply(&phrase, active_lang) {
            return ConfirmationOutcome::Confirmed(self.command.clone());
        }
        ConfirmationOutcome::Unrelated
    }
}

struct ReplyTable {
    code: &'static str,
    confirm: &'static [&'static str],
    cancel: &'static [&'static str],
}

const REPLY_TABLES: &[ReplyTable] = &[
    ReplyTable {
        code: "en",
        confirm: &[
            "yes",
            "yeah",
            "yep",
            "confirm",
            "confirmed",
            "do it",
            "go ahead",
            "proceed",
            "ok",
            "okay",
            "sure",
            "yes please",
            "yes confirm",
        ],
        cancel: &[
            "no",
            "nope",
            "nah",
            "cancel",
            "abort",
            "never mind",
            "nevermind",
            "stop",
            "don't",
            "dont",
            "no thanks",
            "no cancel",
            "cancel that",
            "forget it",
        ],
    },
    ReplyTable {
        code: "ar",
        confirm: &["نعم", "تأكيد", "موافق"],
        cancel: &["لا", "إلغاء", "الغاء"],
    },
    ReplyTable {
        code: "de",
        confirm: &["ja", "bestätigen", "bestätige", "mach es"],
        cancel: &["nein", "abbrechen", "stopp", "lass es"],
    },
    ReplyTable {
        code: "el",
        confirm: &["ναι", "επιβεβαίωση"],
        cancel: &["όχι", "ακύρωση"],
    },
    ReplyTable {
        code: "es",
        confirm: &["sí", "si", "confirmar", "confirmo", "vale", "hazlo"],
        cancel: &["no", "cancelar", "olvídalo"],
    },
    ReplyTable {
        code: "fr",
        confirm: &["oui", "confirmer", "confirme", "vas-y", "d'accord"],
        cancel: &["non", "annuler", "annule", "laisse tomber"],
    },
    ReplyTable {
        code: "it",
        confirm: &["sì", "si", "conferma", "confermo", "va bene"],
        cancel: &["no", "annulla", "lascia stare"],
    },
    ReplyTable {
        code: "ja",
        confirm: &["はい", "確認", "実行"],
        cancel: &["いいえ", "キャンセル", "やめて"],
    },
    ReplyTable {
        code: "ko",
        confirm: &["예", "네", "확인", "응"],
        cancel: &["아니요", "아니", "취소"],
    },
    ReplyTable {
        code: "nl",
        confirm: &["ja", "bevestig", "bevestigen", "doe maar"],
        cancel: &["nee", "annuleer", "annuleren"],
    },
    ReplyTable {
        code: "pl",
        confirm: &["tak", "potwierdź", "potwierdzam"],
        cancel: &["nie", "anuluj"],
    },
    ReplyTable {
        code: "pt",
        confirm: &["sim", "confirmar", "confirmo", "pode fazer"],
        cancel: &["não", "nao", "cancelar", "deixa pra lá"],
    },
    ReplyTable {
        code: "vi",
        confirm: &["có", "vâng", "đồng ý", "xác nhận"],
        cancel: &["không", "hủy", "thôi"],
    },
    ReplyTable {
        code: "zh",
        confirm: &["是", "是的", "确认", "好的", "好"],
        cancel: &["不", "不要", "取消", "算了"],
    },
];

fn lang_filter_matches(table_code: &str, active_lang: Option<&str>) -> bool {
    let check_all = active_lang
        .map(str::trim)
        .is_none_or(|l| l.is_empty() || l.eq_ignore_ascii_case("auto"));
    if check_all {
        return true;
    }
    let base = commands::base_lang(active_lang.unwrap().trim());
    table_code == base
}

fn is_confirm_reply(phrase: &str, active_lang: Option<&str>) -> bool {
    REPLY_TABLES
        .iter()
        .filter(|t| lang_filter_matches(t.code, active_lang) || t.code == "en")
        .any(|t| t.confirm.contains(&phrase))
}

fn is_cancel_reply(phrase: &str, active_lang: Option<&str>) -> bool {
    REPLY_TABLES
        .iter()
        .filter(|t| lang_filter_matches(t.code, active_lang) || t.code == "en")
        .any(|t| t.cancel.contains(&phrase))
}

/// Trait implemented by local intent classifiers (lexical, ONNX, or hybrid).
pub trait IntentClassifier: Send + Sync {
    fn classify(&self, utterance: &str, active_lang: Option<&str>) -> Option<IntentPrediction>;
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
    )
}

fn has_internal_sentence_break(phrase: &str) -> bool {
    let chars: Vec<char> = phrase.chars().collect();
    for (idx, &c) in chars.iter().enumerate() {
        if matches!(c, '.' | '!' | '?' | ';' | '。' | '！' | '？' | '؟') {
            if chars[idx + 1..].iter().any(|n| n.is_alphanumeric()) {
                return true;
            }
        }
    }
    false
}

fn has_internal_quote(phrase: &str) -> bool {
    phrase
        .chars()
        .any(|c| matches!(c, '"' | '“' | '”' | '«' | '»' | '「' | '」'))
}

fn has_technical_or_numeric_marker(phrase: &str) -> bool {
    phrase.chars().any(|c| {
        c.is_ascii_digit()
            || matches!(c, '@' | '$' | '€' | '£' | '%' | '#' | '_' | '/' | '\\')
    }) || phrase.contains("://")
}

/// Strict pre-classification safety guard preventing ordinary dictation from being classified.
///
/// Rejects:
/// - Empty utterances
/// - Utterances exceeding `max_words` whitespace-separated words (or `DEFAULT_MAX_COMMAND_CJK_CHARS`
///   CJK characters when unspaced)
/// - Multi-sentence utterances, internal quoted spans, and numeric/technical tokens
/// - Negated commands (`don't`, `do not`, `never`, `not`, `nicht`, `pas`, standalone `no`, etc.)
/// - Sentence-joining prose clauses (`and then`, `because`, `although`, `while`, `when`, `if`, etc.)
pub fn passes_dictation_safety_guard(text: &str, max_words: usize) -> bool {
    let phrase = commands::normalize_phrase(text);
    if phrase.is_empty() || max_words == 0 {
        return false;
    }

    let words: Vec<&str> = phrase.split_whitespace().collect();
    if words.len() > max_words {
        return false;
    }

    let cjk_count = phrase.chars().filter(|&c| is_cjk_char(c)).count();
    if cjk_count > DEFAULT_MAX_COMMAND_CJK_CHARS {
        return false;
    }

    if has_internal_sentence_break(&phrase)
        || has_internal_quote(&phrase)
        || has_technical_or_numeric_marker(&phrase)
    {
        return false;
    }

    // Reject explicit negation / prohibition so "don't delete that" or "do not send" is never acted on.
    const NEGATION_WORDS: &[&str] = &[
        "don't",
        "dont",
        "doesn't",
        "didn't",
        "never",
        "not",
        "no",
        "nicht",
        "kein",
        "keine",
        "keinen",
        "pas",
        "jamais",
        "nunca",
        "non",
        "nie",
        "não",
        "nao",
        "không",
        "όχι",
        "لا",
    ];
    if words
        .iter()
        .any(|w| NEGATION_WORDS.contains(&w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')))
    {
        return false;
    }
    if phrase.contains("不要") || phrase.contains("别") || phrase.contains("しないで") || phrase.contains("하지 마") {
        return false;
    }

    // Reject multi-clause / sentence-joining prose indicators.
    const PROSE_JOINERS: &[&str] = &[
        "then",
        "because",
        "although",
        "however",
        "while",
        "when",
        "whenever",
        "if",
        "unless",
        "before",
        "after",
        "until",
        "whether",
        "which",
        "where",
        "but",
        "about",
        "with",
        "from",
        "into",
        "without",
        "instead",
        "tomorrow",
        "yesterday",
        "later",
        "weil",
        "aber",
        "dann",
        "später",
        "parce",
        "mais",
        "ensuite",
        "porque",
        "pero",
        "después",
        "domani",
        "dopo",
        "później",
    ];
    if words
        .iter()
        .any(|w| PROSE_JOINERS.contains(&w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')))
    {
        return false;
    }

    // Reject English "and" unless part of the polite wrapper "go ahead and ...".
    if words.contains(&"and") && !phrase.starts_with("go ahead and ") {
        return false;
    }

    true
}

// ---------------------------------------------------------------------------
// Backend A: LexicalIntentClassifier (zero-download, deterministic)
// ---------------------------------------------------------------------------

struct NaturalLangTable {
    code: &'static str,
    lead_wrappers: &'static [&'static str],
    trail_wrappers: &'static [&'static str],
    paraphrases: &'static [(&'static str, NaturalCmd, f32)],
    switch_prefixes: &'static [&'static str],
}

#[derive(Clone, Copy)]
enum NaturalCmd {
    NewLine,
    NewParagraph,
    DeleteThat,
    Undo,
    SelectLastSentence,
    CapitalizeThat,
    StopListening,
    Send,
}

impl NaturalCmd {
    fn into_command(self) -> Command {
        match self {
            NaturalCmd::NewLine => Command::NewLine,
            NaturalCmd::NewParagraph => Command::NewParagraph,
            NaturalCmd::DeleteThat => Command::DeleteThat,
            NaturalCmd::Undo => Command::Undo,
            NaturalCmd::SelectLastSentence => Command::SelectLastSentence,
            NaturalCmd::CapitalizeThat => Command::CapitalizeThat,
            NaturalCmd::StopListening => Command::StopListening,
            NaturalCmd::Send => Command::Send,
        }
    }
}

const NATURAL_TABLES: &[NaturalLangTable] = &[
    NaturalLangTable {
        code: "en",
        lead_wrappers: &[
            "please",
            "can you please",
            "could you please",
            "would you please",
            "can you",
            "could you",
            "would you",
            "go ahead and",
            "just",
            "okay",
            "ok",
            "alright",
            "hey",
            "let's",
            "lets",
        ],
        trail_wrappers: &[
            "please",
            "for me",
            "right now",
            "now",
            "thanks",
            "thank you",
        ],
        paraphrases: &[
            // Send (always gated to Confirm as Destructive)
            ("send", NaturalCmd::Send, 0.94),
            ("send this", NaturalCmd::Send, 0.93),
            ("send it", NaturalCmd::Send, 0.92),
            ("send that", NaturalCmd::Send, 0.91),
            ("send message", NaturalCmd::Send, 0.92),
            ("send this message", NaturalCmd::Send, 0.93),
            ("send the message", NaturalCmd::Send, 0.92),
            ("submit", NaturalCmd::Send, 0.88),
            ("submit this", NaturalCmd::Send, 0.89),
            ("submit it", NaturalCmd::Send, 0.88),
            ("hit send", NaturalCmd::Send, 0.92),
            ("fire it off", NaturalCmd::Send, 0.78),
            // DeleteThat (always gated to Confirm as Destructive)
            ("delete that", NaturalCmd::DeleteThat, 0.95),
            ("scratch that", NaturalCmd::DeleteThat, 0.95),
            ("erase that", NaturalCmd::DeleteThat, 0.93),
            ("erase it", NaturalCmd::DeleteThat, 0.88),
            ("erase that last sentence", NaturalCmd::DeleteThat, 0.94),
            ("erase the last sentence", NaturalCmd::DeleteThat, 0.94),
            ("erase last sentence", NaturalCmd::DeleteThat, 0.93),
            ("delete that last sentence", NaturalCmd::DeleteThat, 0.95),
            ("delete the last sentence", NaturalCmd::DeleteThat, 0.95),
            ("delete last sentence", NaturalCmd::DeleteThat, 0.94),
            ("remove that", NaturalCmd::DeleteThat, 0.90),
            ("remove that last sentence", NaturalCmd::DeleteThat, 0.92),
            ("remove the last sentence", NaturalCmd::DeleteThat, 0.92),
            ("remove last sentence", NaturalCmd::DeleteThat, 0.91),
            ("clear that", NaturalCmd::DeleteThat, 0.89),
            ("clear last sentence", NaturalCmd::DeleteThat, 0.90),
            ("clear the last sentence", NaturalCmd::DeleteThat, 0.90),
            ("scratch that last sentence", NaturalCmd::DeleteThat, 0.93),
            ("wipe that", NaturalCmd::DeleteThat, 0.86),
            ("discard that", NaturalCmd::DeleteThat, 0.88),
            ("take that back", NaturalCmd::DeleteThat, 0.84),
            ("delete what i just said", NaturalCmd::DeleteThat, 0.92),
            ("erase what i just said", NaturalCmd::DeleteThat, 0.92),
            ("delete my last line", NaturalCmd::DeleteThat, 0.90),
            ("erase that line", NaturalCmd::DeleteThat, 0.90),
            // Undo
            ("undo", NaturalCmd::Undo, 0.95),
            ("undo that", NaturalCmd::Undo, 0.95),
            ("undo last", NaturalCmd::Undo, 0.91),
            ("undo the last one", NaturalCmd::Undo, 0.90),
            ("revert that", NaturalCmd::Undo, 0.89),
            ("revert last", NaturalCmd::Undo, 0.87),
            ("roll that back", NaturalCmd::Undo, 0.85),
            ("step back", NaturalCmd::Undo, 0.74),
            // NewParagraph
            ("new paragraph", NaturalCmd::NewParagraph, 0.95),
            ("start a new paragraph", NaturalCmd::NewParagraph, 0.93),
            ("start new paragraph", NaturalCmd::NewParagraph, 0.93),
            ("begin a new paragraph", NaturalCmd::NewParagraph, 0.92),
            ("begin new paragraph", NaturalCmd::NewParagraph, 0.92),
            ("add a new paragraph", NaturalCmd::NewParagraph, 0.92),
            ("add new paragraph", NaturalCmd::NewParagraph, 0.92),
            ("insert a new paragraph", NaturalCmd::NewParagraph, 0.93),
            ("insert new paragraph", NaturalCmd::NewParagraph, 0.93),
            ("make a new paragraph", NaturalCmd::NewParagraph, 0.90),
            ("next paragraph", NaturalCmd::NewParagraph, 0.91),
            ("paragraph break", NaturalCmd::NewParagraph, 0.92),
            ("new para", NaturalCmd::NewParagraph, 0.82),
            // NewLine
            ("new line", NaturalCmd::NewLine, 0.95),
            ("newline", NaturalCmd::NewLine, 0.95),
            ("start a new line", NaturalCmd::NewLine, 0.93),
            ("start new line", NaturalCmd::NewLine, 0.93),
            ("add a new line", NaturalCmd::NewLine, 0.92),
            ("add new line", NaturalCmd::NewLine, 0.92),
            ("insert a new line", NaturalCmd::NewLine, 0.93),
            ("insert new line", NaturalCmd::NewLine, 0.93),
            ("next line", NaturalCmd::NewLine, 0.91),
            ("line break", NaturalCmd::NewLine, 0.92),
            ("go to the next line", NaturalCmd::NewLine, 0.91),
            ("go to next line", NaturalCmd::NewLine, 0.91),
            ("move to the next line", NaturalCmd::NewLine, 0.90),
            ("drop to a new line", NaturalCmd::NewLine, 0.89),
            // SelectLastSentence
            ("select last sentence", NaturalCmd::SelectLastSentence, 0.95),
            ("select the last sentence", NaturalCmd::SelectLastSentence, 0.94),
            ("select that last sentence", NaturalCmd::SelectLastSentence, 0.93),
            ("select my last sentence", NaturalCmd::SelectLastSentence, 0.92),
            ("highlight the last sentence", NaturalCmd::SelectLastSentence, 0.92),
            ("highlight last sentence", NaturalCmd::SelectLastSentence, 0.92),
            ("highlight that sentence", NaturalCmd::SelectLastSentence, 0.89),
            ("select that sentence", NaturalCmd::SelectLastSentence, 0.90),
            ("select previous sentence", NaturalCmd::SelectLastSentence, 0.92),
            ("select the previous sentence", NaturalCmd::SelectLastSentence, 0.92),
            // CapitalizeThat
            ("capitalize that", NaturalCmd::CapitalizeThat, 0.95),
            ("capitalise that", NaturalCmd::CapitalizeThat, 0.95),
            ("capitalize it", NaturalCmd::CapitalizeThat, 0.92),
            ("capitalise it", NaturalCmd::CapitalizeThat, 0.92),
            ("capitalize this", NaturalCmd::CapitalizeThat, 0.91),
            ("capitalize the last word", NaturalCmd::CapitalizeThat, 0.92),
            ("capitalize that word", NaturalCmd::CapitalizeThat, 0.92),
            ("make that uppercase", NaturalCmd::CapitalizeThat, 0.90),
            ("make that capital", NaturalCmd::CapitalizeThat, 0.88),
            ("uppercase that", NaturalCmd::CapitalizeThat, 0.90),
            // StopListening
            ("stop listening", NaturalCmd::StopListening, 0.95),
            ("stop dictation", NaturalCmd::StopListening, 0.95),
            ("stop recording", NaturalCmd::StopListening, 0.93),
            ("pause listening", NaturalCmd::StopListening, 0.91),
            ("pause dictation", NaturalCmd::StopListening, 0.91),
            ("end dictation", NaturalCmd::StopListening, 0.92),
            ("finish dictation", NaturalCmd::StopListening, 0.90),
            ("turn off listening", NaturalCmd::StopListening, 0.91),
            ("stop transcribing", NaturalCmd::StopListening, 0.92),
        ],
        switch_prefixes: &[
            "switch language to ",
            "change language to ",
            "change to ",
            "switch to ",
            "dictate in ",
            "speak in ",
            "use ",
        ],
    },
    NaturalLangTable {
        code: "de",
        lead_wrappers: &["bitte", "kannst du", "könntest du"],
        trail_wrappers: &["bitte", "mal", "jetzt"],
        paraphrases: &[
            ("schick das ab", NaturalCmd::Send, 0.92),
            ("schick es ab", NaturalCmd::Send, 0.91),
            ("das senden", NaturalCmd::Send, 0.91),
            ("nachricht senden", NaturalCmd::Send, 0.92),
            ("abschicken", NaturalCmd::Send, 0.93),
            ("senden", NaturalCmd::Send, 0.93),
            ("lösch das", NaturalCmd::DeleteThat, 0.93),
            ("lösch den letzten satz", NaturalCmd::DeleteThat, 0.93),
            ("letzten satz löschen", NaturalCmd::DeleteThat, 0.93),
            ("streich den letzten satz", NaturalCmd::DeleteThat, 0.92),
            ("starte einen neuen absatz", NaturalCmd::NewParagraph, 0.92),
            ("mach einen neuen absatz", NaturalCmd::NewParagraph, 0.91),
            ("nächster absatz", NaturalCmd::NewParagraph, 0.91),
            ("nächste zeile", NaturalCmd::NewLine, 0.91),
            ("zeilenumbruch", NaturalCmd::NewLine, 0.92),
            ("mach eine neue zeile", NaturalCmd::NewLine, 0.90),
            ("aufnahme stoppen", NaturalCmd::StopListening, 0.92),
            ("hör auf zu diktieren", NaturalCmd::StopListening, 0.92),
            ("diktat pausieren", NaturalCmd::StopListening, 0.90),
            ("rückgängig machen", NaturalCmd::Undo, 0.92),
        ],
        switch_prefixes: &["sprache wechseln auf ", "sprache wechseln zu ", "wechsle zu "],
    },
    NaturalLangTable {
        code: "fr",
        lead_wrappers: &["s'il te plaît", "s'il vous plaît", "peux-tu", "pouvez-vous"],
        trail_wrappers: &["s'il te plaît", "s'il vous plaît", "stp", "svp", "maintenant"],
        paraphrases: &[
            ("envoie ça", NaturalCmd::Send, 0.93),
            ("envoie le", NaturalCmd::Send, 0.91),
            ("envoie ce message", NaturalCmd::Send, 0.93),
            ("envoyer ça", NaturalCmd::Send, 0.92),
            ("envoyer le message", NaturalCmd::Send, 0.92),
            ("efface cette phrase", NaturalCmd::DeleteThat, 0.93),
            ("efface la dernière phrase", NaturalCmd::DeleteThat, 0.94),
            ("supprime la dernière phrase", NaturalCmd::DeleteThat, 0.94),
            ("commence un nouveau paragraphe", NaturalCmd::NewParagraph, 0.93),
            ("fais un nouveau paragraphe", NaturalCmd::NewParagraph, 0.91),
            ("paragraphe suivant", NaturalCmd::NewParagraph, 0.91),
            ("ligne suivante", NaturalCmd::NewLine, 0.91),
            ("passe à la ligne", NaturalCmd::NewLine, 0.92),
            ("saut de ligne", NaturalCmd::NewLine, 0.92),
            ("arrête l'enregistrement", NaturalCmd::StopListening, 0.92),
            ("mets la dictée en pause", NaturalCmd::StopListening, 0.90),
            ("annule le dernier", NaturalCmd::Undo, 0.90),
        ],
        switch_prefixes: &["change de langue en ", "changer la langue en ", "passe en "],
    },
    NaturalLangTable {
        code: "es",
        lead_wrappers: &["por favor", "puedes", "podrías"],
        trail_wrappers: &["por favor", "ahora"],
        paraphrases: &[
            ("envía esto", NaturalCmd::Send, 0.93),
            ("envía eso", NaturalCmd::Send, 0.92),
            ("manda esto", NaturalCmd::Send, 0.91),
            ("manda eso", NaturalCmd::Send, 0.91),
            ("enviar esto", NaturalCmd::Send, 0.92),
            ("enviar mensaje", NaturalCmd::Send, 0.92),
            ("borra esa frase", NaturalCmd::DeleteThat, 0.93),
            ("borra la última frase", NaturalCmd::DeleteThat, 0.94),
            ("borra la última oración", NaturalCmd::DeleteThat, 0.94),
            ("elimina la última frase", NaturalCmd::DeleteThat, 0.93),
            ("empieza un nuevo párrafo", NaturalCmd::NewParagraph, 0.93),
            ("inicia un nuevo párrafo", NaturalCmd::NewParagraph, 0.93),
            ("siguiente párrafo", NaturalCmd::NewParagraph, 0.91),
            ("siguiente línea", NaturalCmd::NewLine, 0.91),
            ("pasa a la siguiente línea", NaturalCmd::NewLine, 0.91),
            ("deja de grabar", NaturalCmd::StopListening, 0.92),
            ("pausa el dictado", NaturalCmd::StopListening, 0.91),
            ("deshaz lo último", NaturalCmd::Undo, 0.91),
        ],
        switch_prefixes: &["cambia el idioma a ", "cambiar idioma a ", "cambia a "],
    },
    NaturalLangTable {
        code: "it",
        lead_wrappers: &["per favore", "per piacere", "puoi"],
        trail_wrappers: &["per favore", "per piacere", "ora"],
        paraphrases: &[
            ("invia questo", NaturalCmd::Send, 0.92),
            ("manda questo", NaturalCmd::Send, 0.91),
            ("invia il messaggio", NaturalCmd::Send, 0.92),
            ("cancella l'ultima frase", NaturalCmd::DeleteThat, 0.94),
            ("elimina l'ultima frase", NaturalCmd::DeleteThat, 0.93),
            ("inizia un nuovo paragrafo", NaturalCmd::NewParagraph, 0.93),
            ("paragrafo successivo", NaturalCmd::NewParagraph, 0.91),
            ("riga successiva", NaturalCmd::NewLine, 0.91),
            ("vai a capo", NaturalCmd::NewLine, 0.92),
            ("ferma la registrazione", NaturalCmd::StopListening, 0.92),
        ],
        switch_prefixes: &["cambia lingua in ", "passa a ", "passa all'"],
    },
    NaturalLangTable {
        code: "pt",
        lead_wrappers: &["por favor", "pode", "poderia"],
        trail_wrappers: &["por favor", "agora"],
        paraphrases: &[
            ("envia isso", NaturalCmd::Send, 0.93),
            ("envie isso", NaturalCmd::Send, 0.93),
            ("manda isso", NaturalCmd::Send, 0.91),
            ("enviar mensagem", NaturalCmd::Send, 0.92),
            ("apaga a última frase", NaturalCmd::DeleteThat, 0.94),
            ("apague isso", NaturalCmd::DeleteThat, 0.92),
            ("começa um novo parágrafo", NaturalCmd::NewParagraph, 0.93),
            ("próximo parágrafo", NaturalCmd::NewParagraph, 0.91),
            ("próxima linha", NaturalCmd::NewLine, 0.91),
            ("para de gravar", NaturalCmd::StopListening, 0.92),
        ],
        switch_prefixes: &["muda o idioma para ", "mudar para "],
    },
    NaturalLangTable {
        code: "nl",
        lead_wrappers: &["alsjeblieft", "alstublieft", "kun je"],
        trail_wrappers: &["alsjeblieft", "alstublieft", "nu"],
        paraphrases: &[
            ("stuur dit", NaturalCmd::Send, 0.92),
            ("verstuur dit", NaturalCmd::Send, 0.93),
            ("verwijder de laatste zin", NaturalCmd::DeleteThat, 0.94),
            ("wis de laatste zin", NaturalCmd::DeleteThat, 0.93),
            ("begin een nieuwe alinea", NaturalCmd::NewParagraph, 0.93),
            ("volgende regel", NaturalCmd::NewLine, 0.91),
        ],
        switch_prefixes: &["wissel taal naar ", "wissel naar "],
    },
    NaturalLangTable {
        code: "pl",
        lead_wrappers: &["proszę", "możesz"],
        trail_wrappers: &["proszę", "teraz"],
        paraphrases: &[
            ("wyślij to", NaturalCmd::Send, 0.93),
            ("wyślij wiadomość", NaturalCmd::Send, 0.92),
            ("usuń ostatnie zdanie", NaturalCmd::DeleteThat, 0.94),
            ("zacznij nowy akapit", NaturalCmd::NewParagraph, 0.93),
            ("następna linia", NaturalCmd::NewLine, 0.91),
        ],
        switch_prefixes: &["zmień język na ", "przełącz na "],
    },
    NaturalLangTable {
        code: "ja",
        lead_wrappers: &[],
        trail_wrappers: &["お願いします", "ください", "してください", "して"],
        paraphrases: &[
            ("送信して", NaturalCmd::Send, 0.93),
            ("これを送信", NaturalCmd::Send, 0.93),
            ("送って", NaturalCmd::Send, 0.88),
            ("今の文を削除", NaturalCmd::DeleteThat, 0.94),
            ("最後の文を削除", NaturalCmd::DeleteThat, 0.94),
            ("今のを消して", NaturalCmd::DeleteThat, 0.92),
            ("新しい段落を始めて", NaturalCmd::NewParagraph, 0.93),
            ("次の段落", NaturalCmd::NewParagraph, 0.91),
            ("次の行", NaturalCmd::NewLine, 0.91),
            ("改行して", NaturalCmd::NewLine, 0.93),
            ("録音を止めて", NaturalCmd::StopListening, 0.92),
            ("元に戻して", NaturalCmd::Undo, 0.92),
        ],
        switch_prefixes: &[],
    },
    NaturalLangTable {
        code: "ko",
        lead_wrappers: &["좀"],
        trail_wrappers: &["해주세요", "해줘", "부탁해"],
        paraphrases: &[
            ("이거 보내", NaturalCmd::Send, 0.92),
            ("보내줘", NaturalCmd::Send, 0.92),
            ("전송해", NaturalCmd::Send, 0.93),
            ("방금 문장 지워", NaturalCmd::DeleteThat, 0.94),
            ("마지막 문장 삭제", NaturalCmd::DeleteThat, 0.94),
            ("새 문단 시작", NaturalCmd::NewParagraph, 0.93),
            ("다음 문단", NaturalCmd::NewParagraph, 0.91),
            ("다음 줄", NaturalCmd::NewLine, 0.91),
            ("줄 바꿔", NaturalCmd::NewLine, 0.92),
            ("녹음 중지", NaturalCmd::StopListening, 0.92),
        ],
        switch_prefixes: &[],
    },
    NaturalLangTable {
        code: "zh",
        lead_wrappers: &["请", "帮我", "麻烦"],
        trail_wrappers: &["一下", "吧"],
        paraphrases: &[
            ("发送这个", NaturalCmd::Send, 0.93),
            ("发出去", NaturalCmd::Send, 0.91),
            ("发送消息", NaturalCmd::Send, 0.93),
            ("删掉那句", NaturalCmd::DeleteThat, 0.93),
            ("删除最后一句", NaturalCmd::DeleteThat, 0.94),
            ("删掉刚才那句话", NaturalCmd::DeleteThat, 0.94),
            ("开始新段落", NaturalCmd::NewParagraph, 0.93),
            ("下一段", NaturalCmd::NewParagraph, 0.91),
            ("另起一段", NaturalCmd::NewParagraph, 0.92),
            ("换一行", NaturalCmd::NewLine, 0.92),
            ("下一行", NaturalCmd::NewLine, 0.91),
            ("停止录音", NaturalCmd::StopListening, 0.92),
            ("暂停听写", NaturalCmd::StopListening, 0.91),
        ],
        switch_prefixes: &["切换语言到", "换成"],
    },
    NaturalLangTable {
        code: "ar",
        lead_wrappers: &["من فضلك", "لو سمحت"],
        trail_wrappers: &["من فضلك", "لو سمحت"],
        paraphrases: &[
            ("أرسل هذا", NaturalCmd::Send, 0.93),
            ("أرسل الرسالة", NaturalCmd::Send, 0.93),
            ("احذف الجملة الأخيرة", NaturalCmd::DeleteThat, 0.94),
            ("امسح الجملة الأخيرة", NaturalCmd::DeleteThat, 0.94),
            ("ابدأ فقرة جديدة", NaturalCmd::NewParagraph, 0.93),
            ("السطر التالي", NaturalCmd::NewLine, 0.91),
        ],
        switch_prefixes: &["غير اللغة إلى "],
    },
    NaturalLangTable {
        code: "vi",
        lead_wrappers: &["làm ơn", "hãy"],
        trail_wrappers: &["giúp tôi", "đi", "nhé"],
        paraphrases: &[
            ("gửi cái này", NaturalCmd::Send, 0.93),
            ("gửi tin nhắn", NaturalCmd::Send, 0.93),
            ("xóa câu cuối", NaturalCmd::DeleteThat, 0.94),
            ("xóa câu vừa rồi", NaturalCmd::DeleteThat, 0.94),
            ("bắt đầu đoạn mới", NaturalCmd::NewParagraph, 0.93),
            ("xuống hàng", NaturalCmd::NewLine, 0.92),
        ],
        switch_prefixes: &["đổi ngôn ngữ sang "],
    },
    NaturalLangTable {
        code: "el",
        lead_wrappers: &["παρακαλώ", "μπορείς να"],
        trail_wrappers: &["παρακαλώ", "τώρα"],
        paraphrases: &[
            ("στείλε αυτό", NaturalCmd::Send, 0.93),
            ("στείλε το μήνυμα", NaturalCmd::Send, 0.93),
            ("σβήσε την τελευταία πρόταση", NaturalCmd::DeleteThat, 0.94),
            ("ξεκίνα νέα παράγραφο", NaturalCmd::NewParagraph, 0.93),
            ("επόμενη γραμμή", NaturalCmd::NewLine, 0.91),
        ],
        switch_prefixes: &["άλλαξε γλώσσα σε "],
    },
];

/// Zero-download, deterministic natural-phrasing intent classifier.
#[derive(Clone, Debug)]
pub struct LexicalIntentClassifier {
    pub max_words: usize,
}

impl Default for LexicalIntentClassifier {
    fn default() -> Self {
        Self {
            max_words: DEFAULT_MAX_COMMAND_WORDS,
        }
    }
}

impl LexicalIntentClassifier {
    pub fn new(max_words: usize) -> Self {
        Self { max_words }
    }
}

fn strip_english_hedges(phrase: &str) -> (&str, f32) {
    for hedge in ["maybe ", "perhaps ", "probably ", "i think ", "kind of "] {
        if let Some(rest) = phrase.strip_prefix(hedge) {
            return (rest.trim(), 0.24);
        }
    }
    (phrase, 0.0)
}

fn strip_wrappers<'a>(mut s: &'a str, table: &NaturalLangTable) -> (&'a str, usize) {
    let mut stripped = 0usize;
    for _ in 0..2 {
        let before = s;
        for &lead in table.lead_wrappers {
            if let Some(rest) = s.strip_prefix(lead) {
                let boundary = rest.is_empty()
                    || rest.starts_with(|c: char| c.is_whitespace() || c == ',' || c == '、')
                    || is_cjk_char(lead.chars().next().unwrap_or(' '));
                if boundary {
                    let trimmed = rest.trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, ',' | '،' | '、' | '，')
                    });
                    if !trimmed.is_empty() {
                        s = trimmed;
                        stripped += 1;
                        break;
                    }
                }
            }
        }
        for &trail in table.trail_wrappers {
            if let Some(rest) = s.strip_suffix(trail) {
                let boundary = rest.is_empty()
                    || rest.ends_with(|c: char| c.is_whitespace() || c == ',' || c == '、')
                    || is_cjk_char(trail.chars().next().unwrap_or(' '));
                if boundary {
                    let trimmed = rest.trim_end_matches(|c: char| {
                        c.is_whitespace() || matches!(c, ',' | '،' | '、' | '，')
                    });
                    if !trimmed.is_empty() {
                        s = trimmed;
                        stripped += 1;
                        break;
                    }
                }
            }
        }
        if s == before {
            break;
        }
    }
    (s, stripped)
}

/// Closed-vocabulary English slot scorer for slight conversational paraphrases.
///
/// Every token in `core` must belong to the matched command's closed vocabulary; any unknown
/// content noun (e.g. `"file"`, `"change"`, `"mateo"`, `"dark"`, `"mode"`) causes immediate
/// rejection so ordinary short dictation is never misclassified.
fn score_english_slots(core: &str) -> Option<(Command, f32)> {
    let tokens: Vec<&str> = core
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''))
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() || tokens.len() > 6 {
        return None;
    }

    let is_det = |t: &str| matches!(t, "a" | "an" | "the" | "this" | "that" | "my" | "it");

    // 1. DeleteThat: delete/erase/remove/clear/scratch/wipe + deictic/last + optional sentence/line/word
    let has_del_verb = tokens
        .iter()
        .any(|&t| matches!(t, "delete" | "erase" | "remove" | "clear" | "scratch" | "wipe"));
    if has_del_verb
        && tokens.iter().all(|&t| {
            matches!(
                t,
                "delete"
                    | "erase"
                    | "remove"
                    | "clear"
                    | "scratch"
                    | "wipe"
                    | "last"
                    | "previous"
                    | "sentence"
                    | "line"
                    | "word"
                    | "phrase"
            ) || is_det(t)
        })
        && tokens.iter().any(|&t| {
            matches!(t, "that" | "it" | "this" | "last" | "previous" | "sentence" | "line")
        })
    {
        return Some((Command::DeleteThat, 0.87));
    }

    // 2. NewParagraph: verb(start/begin/add/insert/make/new) + optional new/next + paragraph
    if tokens.contains(&"paragraph")
        && tokens.iter().all(|&t| {
            matches!(
                t,
                "start" | "begin" | "add" | "insert" | "make" | "create" | "new" | "next" | "paragraph"
            ) || is_det(t)
        })
        && tokens.iter().any(|&t| matches!(t, "new" | "next" | "start" | "begin" | "insert"))
    {
        return Some((Command::NewParagraph, 0.88));
    }

    // 3. NewLine: verb(start/add/insert/make/go/move) + new/next + line
    if tokens.contains(&"line")
        && tokens.iter().all(|&t| {
            matches!(
                t,
                "start"
                    | "add"
                    | "insert"
                    | "make"
                    | "go"
                    | "move"
                    | "drop"
                    | "to"
                    | "new"
                    | "next"
                    | "line"
            ) || is_det(t)
        })
        && tokens.iter().any(|&t| matches!(t, "new" | "next"))
    {
        return Some((Command::NewLine, 0.88));
    }

    // 4. Send: send/submit + optional this/it/that/message
    if tokens.iter().any(|&t| matches!(t, "send" | "submit"))
        && tokens
            .iter()
            .all(|&t| matches!(t, "send" | "submit" | "message" | "off") || is_det(t))
    {
        return Some((Command::Send, 0.87));
    }

    // 5. SelectLastSentence: select/highlight + last/previous/that + sentence
    if tokens.contains(&"sentence")
        && tokens.iter().any(|&t| matches!(t, "select" | "highlight"))
        && tokens.iter().all(|&t| {
            matches!(t, "select" | "highlight" | "last" | "previous" | "sentence") || is_det(t)
        })
    {
        return Some((Command::SelectLastSentence, 0.88));
    }

    // 6. CapitalizeThat: capitalize/capitalise/uppercase + deictic/last + optional word
    if tokens
        .iter()
        .any(|&t| matches!(t, "capitalize" | "capitalise" | "uppercase"))
        && tokens.iter().all(|&t| {
            matches!(
                t,
                "capitalize" | "capitalise" | "uppercase" | "make" | "last" | "previous" | "word"
            ) || is_det(t)
        })
    {
        return Some((Command::CapitalizeThat, 0.87));
    }

    // 7. Undo: undo/revert + optional deictic/last
    if tokens.iter().any(|&t| matches!(t, "undo" | "revert"))
        && tokens
            .iter()
            .all(|&t| matches!(t, "undo" | "revert" | "last" | "previous") || is_det(t))
    {
        return Some((Command::Undo, 0.87));
    }

    None
}

fn match_natural_table(
    table: &NaturalLangTable,
    phrase: &str,
    active_lang: Option<&str>,
) -> Option<IntentPrediction> {
    let (dehedged, hedge_penalty) = if table.code == "en" {
        strip_english_hedges(phrase)
    } else {
        (phrase, 0.0)
    };
    let (core, wrapper_count) = strip_wrappers(dehedged, table);
    if core.is_empty() {
        return None;
    }

    let wrapper_penalty = (wrapper_count.min(2) as f32) * 0.015;

    for &(pat, cmd, base_conf) in table.paraphrases {
        if core == pat {
            let conf = (base_conf - wrapper_penalty - hedge_penalty).clamp(0.0, 0.99);
            return Some(IntentPrediction {
                command: cmd.into_command(),
                confidence: conf,
                source: IntentSource::Lexical,
            });
        }
    }

    for &prefix in table.switch_prefixes {
        if let Some(rest) = core.strip_prefix(prefix) {
            let target = rest
                .trim()
                .trim_end_matches(" language")
                .trim_end_matches(" mode")
                .trim();
            if let Some(lang) = commands::match_language_name(target, active_lang) {
                // Softer prefixes like "use french" stay in Confirm band unless wrapped clearly.
                let base_conf = if prefix == "use " { 0.74 } else { 0.91 };
                let conf = (base_conf - wrapper_penalty - hedge_penalty).clamp(0.0, 0.99);
                return Some(IntentPrediction {
                    command: Command::SwitchLanguage(lang),
                    confidence: conf,
                    source: IntentSource::Lexical,
                });
            }
        }
    }

    if table.code == "en" {
        if let Some((cmd, base_conf)) = score_english_slots(core) {
            let conf = (base_conf - wrapper_penalty - hedge_penalty).clamp(0.0, 0.99);
            return Some(IntentPrediction {
                command: cmd,
                confidence: conf,
                source: IntentSource::Lexical,
            });
        }
    }

    None
}

impl IntentClassifier for LexicalIntentClassifier {
    fn classify(&self, utterance: &str, active_lang: Option<&str>) -> Option<IntentPrediction> {
        if !passes_dictation_safety_guard(utterance, self.max_words) {
            return None;
        }
        let phrase = commands::normalize_phrase(utterance);
        let check_all = active_lang
            .map(str::trim)
            .is_none_or(|l| l.is_empty() || l.eq_ignore_ascii_case("auto"));
        if check_all {
            let mut best: Option<IntentPrediction> = None;
            for table in NATURAL_TABLES {
                if let Some(pred) = match_natural_table(table, &phrase, active_lang) {
                    if best
                        .as_ref()
                        .is_none_or(|b| pred.confidence > b.confidence)
                    {
                        best = Some(pred);
                    }
                }
            }
            return best;
        }

        let base = commands::base_lang(active_lang.unwrap().trim());
        NATURAL_TABLES
            .iter()
            .find(|table| table.code == base)
            .and_then(|table| match_natural_table(table, &phrase, active_lang))
    }
}

// ---------------------------------------------------------------------------
// Backend B: OnnxIntentClassifier (optional local int8 ONNX via `ort`)
// ---------------------------------------------------------------------------

fn ort_err<R>(e: ort::Error<R>) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

/// Locates an optional local int8 ONNX intent classifier model, if installed.
pub fn find_model_path(models_root: &Path, config_dir: &Path) -> Option<PathBuf> {
    [
        models_root.join("models/intent").join(MODEL_FILENAME),
        config_dir.join("models/intent").join(MODEL_FILENAME),
        models_root.join("models/pipeline").join(MODEL_FILENAME),
        config_dir.join("models/pipeline").join(MODEL_FILENAME),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Sidecar configuration for a local ONNX intent classifier (e.g. Laya int8 ONNX).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct OnnxIntentConfig {
    /// Ordered label names aligned with the model's output logit indices.
    pub labels: Vec<String>,
    pub max_seq_len: usize,
    /// Softmax temperature for probability calibration (`> 0.0`, default `1.0`).
    pub temperature: f32,
    pub lowercase: bool,
    pub cls_token: String,
    pub sep_token: String,
    pub unk_token: String,
    pub pad_token: String,
    /// Optional inline token-to-id vocabulary; if omitted, sibling `vocab.txt` or `tokenizer.json` is loaded.
    #[serde(default)]
    pub vocab: Option<HashMap<String, i64>>,
}

impl Default for OnnxIntentConfig {
    fn default() -> Self {
        Self {
            labels: vec![
                "none".into(),
                "new_line".into(),
                "new_paragraph".into(),
                "delete_that".into(),
                "undo".into(),
                "select_last_sentence".into(),
                "capitalize_that".into(),
                "stop_listening".into(),
                "send".into(),
                "switch_language".into(),
            ],
            max_seq_len: 64,
            temperature: 1.0,
            lowercase: true,
            cls_token: "[CLS]".into(),
            sep_token: "[SEP]".into(),
            unk_token: "[UNK]".into(),
            pad_token: "[PAD]".into(),
            vocab: None,
        }
    }
}

/// Pure-Rust lightweight WordPiece tokenizer (no extra crate dependencies).
#[derive(Clone, Debug)]
struct WordPieceTokenizer {
    vocab: HashMap<String, i64>,
    cls_id: Option<i64>,
    sep_id: Option<i64>,
    unk_id: i64,
    lowercase: bool,
    max_seq_len: usize,
}

impl WordPieceTokenizer {
    fn from_config(cfg: &OnnxIntentConfig, model_dir: &Path) -> Result<Self> {
        let vocab = if let Some(v) = &cfg.vocab {
            v.clone()
        } else {
            load_sibling_vocab(model_dir)?
        };
        ensure!(!vocab.is_empty(), "intent tokenizer vocabulary is empty");
        let cls_id = vocab
            .get(&cfg.cls_token)
            .or_else(|| vocab.get("<s>"))
            .copied();
        let sep_id = vocab
            .get(&cfg.sep_token)
            .or_else(|| vocab.get("</s>"))
            .copied();
        let unk_id = vocab
            .get(&cfg.unk_token)
            .or_else(|| vocab.get("<unk>"))
            .copied()
            .unwrap_or(0);
        Ok(Self {
            vocab,
            cls_id,
            sep_id,
            unk_id,
            lowercase: cfg.lowercase,
            max_seq_len: cfg.max_seq_len.clamp(4, 512),
        })
    }

    fn encode(&self, text: &str) -> (Vec<i64>, Vec<i64>, Vec<i64>) {
        let normalized = if self.lowercase {
            text.to_lowercase()
        } else {
            text.to_string()
        };

        let mut ids = Vec::with_capacity(self.max_seq_len.min(32));
        if let Some(cls) = self.cls_id {
            ids.push(cls);
        }
        let reserve_sep = usize::from(self.sep_id.is_some());
        let content_limit = self.max_seq_len.saturating_sub(reserve_sep);

        for word in split_basic_tokens(&normalized) {
            if ids.len() >= content_limit {
                break;
            }
            if let Some(&id) = self.vocab.get(&word) {
                ids.push(id);
                continue;
            }
            // Greedy longest-match WordPiece splitting.
            let chars: Vec<char> = word.chars().collect();
            let mut start = 0usize;
            let mut sub_ids = Vec::new();
            let mut failed = false;
            while start < chars.len() {
                let mut end = chars.len();
                let mut found = None;
                while start < end {
                    let piece: String = if start == 0 {
                        chars[start..end].iter().collect()
                    } else {
                        let mut s = String::from("##");
                        s.extend(&chars[start..end]);
                        s
                    };
                    if let Some(&id) = self.vocab.get(&piece) {
                        found = Some((id, end));
                        break;
                    }
                    end -= 1;
                }
                match found {
                    Some((id, next)) => {
                        sub_ids.push(id);
                        start = next;
                    }
                    None => {
                        failed = true;
                        break;
                    }
                }
            }
            if failed || sub_ids.is_empty() {
                ids.push(self.unk_id);
            } else {
                for id in sub_ids {
                    if ids.len() >= content_limit {
                        break;
                    }
                    ids.push(id);
                }
            }
        }

        if let Some(sep) = self.sep_id {
            if ids.len() < self.max_seq_len {
                ids.push(sep);
            }
        }
        if ids.is_empty() {
            ids.push(self.unk_id);
        }

        let len = ids.len();
        let attention_mask = vec![1i64; len];
        let token_type_ids = vec![0i64; len];
        (ids, attention_mask, token_type_ids)
    }
}

fn split_basic_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else if is_cjk_char(c) || c.is_ascii_punctuation() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(c.to_string());
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn load_sibling_vocab(dir: &Path) -> Result<HashMap<String, i64>> {
    let vocab_txt = dir.join("vocab.txt");
    if vocab_txt.is_file() {
        let raw = std::fs::read_to_string(&vocab_txt)
            .with_context(|| format!("failed to read {}", vocab_txt.display()))?;
        let mut map = HashMap::new();
        for (idx, line) in raw.lines().enumerate() {
            let tok = line.trim_end_matches('\r');
            if !tok.is_empty() {
                map.insert(tok.to_string(), idx as i64);
            }
        }
        return Ok(map);
    }

    let tok_json = dir.join("tokenizer.json");
    if tok_json.is_file() {
        let raw = std::fs::read_to_string(&tok_json)
            .with_context(|| format!("failed to read {}", tok_json.display()))?;
        let val: serde_json::Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", tok_json.display()))?;
        if let Some(obj) = val.pointer("/model/vocab").and_then(|v| v.as_object()) {
            let mut map = HashMap::with_capacity(obj.len());
            for (k, v) in obj {
                if let Some(id) = v.as_i64() {
                    map.insert(k.clone(), id);
                }
            }
            return Ok(map);
        }
    }

    bail!(
        "no vocabulary found next to ONNX intent model in {} (expected vocab in {}, vocab.txt, or tokenizer.json)",
        dir.display(),
        CONFIG_FILENAME
    )
}

/// Computes numerically stable temperature-scaled softmax probabilities.
pub fn softmax_calibrated(logits: &[f32], temperature: f32) -> Vec<f32> {
    if logits.is_empty() {
        return Vec::new();
    }
    let temp = if temperature.is_finite() && temperature > 1e-4 {
        temperature
    } else {
        1.0
    };
    let max_val = logits
        .iter()
        .copied()
        .filter(|x| x.is_finite())
        .fold(f32::NEG_INFINITY, f32::max);
    if !max_val.is_finite() {
        return vec![0.0; logits.len()];
    }
    let exps: Vec<f64> = logits
        .iter()
        .map(|&z| {
            if z.is_finite() {
                (((z - max_val) / temp) as f64).exp()
            } else {
                0.0
            }
        })
        .collect();
    let sum: f64 = exps.iter().sum();
    if sum <= 0.0 || !sum.is_finite() {
        return vec![0.0; logits.len()];
    }
    exps.into_iter().map(|e| (e / sum) as f32).collect()
}

/// Maps a classifier label string (from `intent_config.json`) to a Cadence [`Command`].
///
/// Returns `None` for non-command labels (`"none"`, `"dictation"`, `"other"`, `"o"`).
pub fn parse_intent_label(
    label: &str,
    utterance: &str,
    active_lang: Option<&str>,
) -> Option<Command> {
    let norm = label.trim().to_ascii_lowercase().replace('-', "_");
    match norm.as_str() {
        "none" | "dictation" | "other" | "o" | "null" | "" => None,
        "new_line" | "newline" => Some(Command::NewLine),
        "new_paragraph" | "newparagraph" => Some(Command::NewParagraph),
        "delete_that" | "delete" | "scratch_that" => Some(Command::DeleteThat),
        "undo" => Some(Command::Undo),
        "select_last_sentence" => Some(Command::SelectLastSentence),
        "capitalize_that" | "capitalize" => Some(Command::CapitalizeThat),
        "stop_listening" | "stop_dictation" => Some(Command::StopListening),
        "send" | "submit" => Some(Command::Send),
        "switch_language" => {
            extract_language_from_utterance(utterance, active_lang).map(Command::SwitchLanguage)
        }
        other => {
            if let Some(code) = other.strip_prefix("switch_language:") {
                let code = code.trim();
                if code.is_empty() || code == "auto" {
                    Some(Command::SwitchLanguage(None))
                } else {
                    Some(Command::SwitchLanguage(Some(code.to_string())))
                }
            } else {
                None
            }
        }
    }
}

fn extract_language_from_utterance(
    utterance: &str,
    active_lang: Option<&str>,
) -> Option<Option<String>> {
    let phrase = commands::normalize_phrase(utterance);
    let words: Vec<&str> = phrase.split_whitespace().collect();
    // Try trailing 1- or 2-word language names (e.g. "mandarin chinese", "french", "auto").
    for width in (1..=2).rev() {
        if words.len() >= width {
            let tail = words[words.len() - width..].join(" ");
            if let Some(lang) = commands::match_language_name(&tail, active_lang) {
                return Some(lang);
            }
        }
    }
    None
}

/// Optional local int8 ONNX intent classifier powered by `ort`.
pub struct OnnxIntentClassifier {
    session: Mutex<Session>,
    tokenizer: WordPieceTokenizer,
    labels: Vec<String>,
    temperature: f32,
    input_ids_name: String,
    attention_mask_name: Option<String>,
    token_type_ids_name: Option<String>,
    output_name: String,
    max_words: usize,
}

impl OnnxIntentClassifier {
    /// Loads an int8 ONNX intent model alongside its sibling `intent_config.json` (if present).
    pub fn load(model_path: &Path) -> Result<Self> {
        let dir = model_path.parent().unwrap_or_else(|| Path::new("."));
        let config_path = dir.join(CONFIG_FILENAME);
        let cfg = if config_path.is_file() {
            let raw = std::fs::read_to_string(&config_path)
                .with_context(|| format!("failed to read {}", config_path.display()))?;
            serde_json::from_str::<OnnxIntentConfig>(&raw)
                .with_context(|| format!("invalid intent config {}", config_path.display()))?
        } else {
            OnnxIntentConfig::default()
        };
        Self::load_with_config(model_path, cfg)
    }

    /// Loads an ONNX intent model using an explicit [`OnnxIntentConfig`].
    pub fn load_with_config(model_path: &Path, cfg: OnnxIntentConfig) -> Result<Self> {
        ensure!(
            model_path.is_file(),
            "intent ONNX model not found at {}",
            model_path.display()
        );
        ensure!(
            !cfg.labels.is_empty(),
            "intent ONNX config must define at least one label"
        );
        let dir = model_path.parent().unwrap_or_else(|| Path::new("."));
        let tokenizer = WordPieceTokenizer::from_config(&cfg, dir)?;

        let env = crate::ort_env()?;
        let session = Session::builder(env)?
            .with_intra_threads(2)
            .map_err(ort_err)?
            .with_inter_threads(1)
            .map_err(ort_err)?
            .with_parallel_execution(false)
            .map_err(ort_err)?
            .with_intra_op_spinning(false)
            .map_err(ort_err)?
            .with_inter_op_spinning(false)
            .map_err(ort_err)?
            .commit_from_file(model_path)
            .with_context(|| {
                format!("failed to load intent ONNX model from {}", model_path.display())
            })?;

        let inputs = session.inputs();
        ensure!(!inputs.is_empty(), "intent ONNX model has no inputs");
        let input_ids_name = inputs
            .iter()
            .find(|i| i.name().contains("input_ids"))
            .or_else(|| inputs.first())
            .context("intent ONNX missing input_ids")?
            .name()
            .to_owned();
        let attention_mask_name = inputs
            .iter()
            .find(|i| i.name().contains("attention_mask"))
            .map(|i| i.name().to_owned());
        let token_type_ids_name = inputs
            .iter()
            .find(|i| i.name().contains("token_type_ids"))
            .map(|i| i.name().to_owned());

        let outputs = session.outputs();
        let output_name = outputs
            .iter()
            .find(|o| o.name() == "logits")
            .or_else(|| outputs.first())
            .context("intent ONNX model has no outputs")?
            .name()
            .to_owned();

        Ok(Self {
            session: Mutex::new(session),
            tokenizer,
            labels: cfg.labels,
            temperature: cfg.temperature,
            input_ids_name,
            attention_mask_name,
            token_type_ids_name,
            output_name,
            max_words: DEFAULT_MAX_COMMAND_WORDS,
        })
    }

    /// Attempts to discover and load an optional local ONNX intent model.
    ///
    /// Returns `None` gracefully when no model is installed or when loading fails.
    pub fn load_optional(models_root: &Path, config_dir: &Path) -> Option<Self> {
        let path = find_model_path(models_root, config_dir)?;
        Self::load(&path).ok()
    }

    /// Runs ONNX inference and returns `Ok(None)` when the utterance is classified as non-command.
    pub fn classify_result(
        &self,
        utterance: &str,
        active_lang: Option<&str>,
    ) -> Result<Option<IntentPrediction>> {
        if !passes_dictation_safety_guard(utterance, self.max_words) {
            return Ok(None);
        }
        let phrase = commands::normalize_phrase(utterance);
        let (ids, mask, token_types) = self.tokenizer.encode(&phrase);
        let seq_len = ids.len();

        let id_tensor = TensorRef::from_array_view(([1usize, seq_len], ids.as_slice()))?;
        let mut session = self
            .session
            .lock()
            .map_err(|_| anyhow::anyhow!("intent ONNX session lock poisoned"))?;

        let outputs = match (&self.attention_mask_name, &self.token_type_ids_name) {
            (Some(mask_name), Some(type_name)) => {
                let mask_tensor =
                    TensorRef::from_array_view(([1usize, seq_len], mask.as_slice()))?;
                let type_tensor =
                    TensorRef::from_array_view(([1usize, seq_len], token_types.as_slice()))?;
                session.run(ort::inputs![
                    self.input_ids_name.as_str() => id_tensor,
                    mask_name.as_str() => mask_tensor,
                    type_name.as_str() => type_tensor,
                ])?
            }
            (Some(mask_name), None) => {
                let mask_tensor =
                    TensorRef::from_array_view(([1usize, seq_len], mask.as_slice()))?;
                session.run(ort::inputs![
                    self.input_ids_name.as_str() => id_tensor,
                    mask_name.as_str() => mask_tensor,
                ])?
            }
            (None, _) => session.run(ort::inputs![
                self.input_ids_name.as_str() => id_tensor,
            ])?,
        };

        let (_, logits) = outputs
            .get(&self.output_name)
            .context("intent ONNX missing expected output tensor")?
            .try_extract_tensor::<f32>()?;
        ensure!(!logits.is_empty(), "intent ONNX returned empty logits");

        let probs = softmax_calibrated(logits, self.temperature);
        let (best_idx, &best_prob) = probs
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .context("empty softmax output")?;

        let Some(label) = self.labels.get(best_idx) else {
            return Ok(None);
        };
        let Some(command) = parse_intent_label(label, &phrase, active_lang) else {
            return Ok(None);
        };
        Ok(Some(IntentPrediction {
            command,
            confidence: best_prob,
            source: IntentSource::Onnx,
        }))
    }
}

impl IntentClassifier for OnnxIntentClassifier {
    fn classify(&self, utterance: &str, active_lang: Option<&str>) -> Option<IntentPrediction> {
        self.classify_result(utterance, active_lang).ok().flatten()
    }
}

/// Uses [`OnnxIntentClassifier`] when installed locally and gracefully falls back to
/// [`LexicalIntentClassifier`] when absent or unavailable.
pub struct HybridIntentClassifier {
    onnx: Option<OnnxIntentClassifier>,
    lexical: LexicalIntentClassifier,
}

impl Default for HybridIntentClassifier {
    fn default() -> Self {
        Self {
            onnx: None,
            lexical: LexicalIntentClassifier::default(),
        }
    }
}

impl HybridIntentClassifier {
    pub fn new(onnx: Option<OnnxIntentClassifier>, lexical: LexicalIntentClassifier) -> Self {
        Self { onnx, lexical }
    }

    /// Loads an optional ONNX model from standard Cadence paths, falling back cleanly to lexical.
    pub fn load_or_lexical(models_root: &Path, config_dir: &Path) -> Self {
        Self {
            onnx: OnnxIntentClassifier::load_optional(models_root, config_dir),
            lexical: LexicalIntentClassifier::default(),
        }
    }

    pub fn has_onnx_model(&self) -> bool {
        self.onnx.is_some()
    }
}

impl IntentClassifier for HybridIntentClassifier {
    fn classify(&self, utterance: &str, active_lang: Option<&str>) -> Option<IntentPrediction> {
        if let Some(onnx) = &self.onnx {
            if let Ok(result) = onnx.classify_result(utterance, active_lang) {
                return result;
            }
        }
        self.lexical.classify(utterance, active_lang)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_thresholds_and_sanitization() {
        let t = ConfidenceThresholds::default();
        assert_eq!(t.act, 0.85);
        assert_eq!(t.confirm, 0.55);

        // Inverted thresholds clamp act up to confirm.
        let inv = ConfidenceThresholds {
            act: 0.4,
            confirm: 0.7,
        }
        .sanitized();
        assert_eq!(inv.confirm, 0.7);
        assert_eq!(inv.act, 0.7);

        // Non-finite thresholds fall back to defaults safely.
        let nan = ConfidenceThresholds {
            act: f32::NAN,
            confirm: f32::INFINITY,
        }
        .sanitized();
        assert_eq!(nan, ConfidenceThresholds::default());
    }

    #[test]
    fn destructive_commands_never_auto_act_even_at_full_confidence() {
        let thresholds = ConfidenceThresholds {
            act: 0.0,
            confirm: 0.55,
        };
        let gate_strict = ConfidenceGate::new(thresholds, RiskPolicy { undo_is_destructive: true });

        for cmd in [Command::Send, Command::DeleteThat, Command::Undo] {
            for conf in [0.55, 0.85, 0.99, 1.0, 2.0] {
                let (verdict, risk) = gate_strict.evaluate(&cmd, conf);
                assert_eq!(risk, IntentRisk::Destructive, "expected destructive for {cmd:?}");
                assert_eq!(
                    verdict,
                    Verdict::Confirm,
                    "destructive {cmd:?} at conf={conf} must NEVER auto-act"
                );
            }
            // Sub-threshold drops cleanly.
            let (verdict, _) = gate_strict.evaluate(&cmd, 0.54);
            assert_eq!(verdict, Verdict::Drop);
            // NaN drops cleanly.
            let (verdict, _) = gate_strict.evaluate(&cmd, f32::NAN);
            assert_eq!(verdict, Verdict::Drop);
        }

        // When undo_is_destructive is false, Send & DeleteThat STILL remain destructive!
        let gate_relaxed_undo = ConfidenceGate::new(
            ConfidenceThresholds::default(),
            RiskPolicy { undo_is_destructive: false },
        );
        assert_eq!(
            gate_relaxed_undo.evaluate(&Command::Undo, 0.95),
            (Verdict::Act, IntentRisk::Safe)
        );
        assert_eq!(
            gate_relaxed_undo.evaluate(&Command::Send, 1.0),
            (Verdict::Confirm, IntentRisk::Destructive)
        );
        assert_eq!(
            gate_relaxed_undo.evaluate(&Command::DeleteThat, 1.0),
            (Verdict::Confirm, IntentRisk::Destructive)
        );
    }

    #[test]
    fn safe_command_verdict_bands_act_confirm_drop() {
        let gate = ConfidenceGate::default();
        assert_eq!(
            gate.evaluate(&Command::NewParagraph, 0.90),
            (Verdict::Act, IntentRisk::Safe)
        );
        assert_eq!(
            gate.evaluate(&Command::NewParagraph, 0.85),
            (Verdict::Act, IntentRisk::Safe)
        );
        assert_eq!(
            gate.evaluate(&Command::NewParagraph, 0.70),
            (Verdict::Confirm, IntentRisk::Safe)
        );
        assert_eq!(
            gate.evaluate(&Command::NewParagraph, 0.55),
            (Verdict::Confirm, IntentRisk::Safe)
        );
        assert_eq!(
            gate.evaluate(&Command::NewParagraph, 0.54),
            (Verdict::Drop, IntentRisk::Safe)
        );
    }

    #[test]
    fn pending_confirmation_handles_confirm_cancel_unrelated_and_ttl_expiry() {
        let t0 = Instant::now();
        let pending = PendingConfirmation::with_default_ttl(
            Command::Send,
            0.94,
            IntentRisk::Destructive,
            t0,
        );
        assert_eq!(pending.ttl, Duration::from_secs(8));
        assert!(pending.prompt_text().contains("send"));

        // Explicit spoken confirm within TTL succeeds.
        assert_eq!(
            pending.handle_reply("Yes, confirm!", Some("en"), t0 + Duration::from_secs(3)),
            ConfirmationOutcome::Confirmed(Command::Send)
        );
        assert_eq!(
            pending.handle_reply("oui", Some("fr"), t0 + Duration::from_secs(2)),
            ConfirmationOutcome::Confirmed(Command::Send)
        );

        // Explicit spoken cancel within TTL cancels.
        assert_eq!(
            pending.handle_reply("Cancel that.", Some("en"), t0 + Duration::from_secs(4)),
            ConfirmationOutcome::Cancelled
        );
        assert_eq!(
            pending.handle_reply("Nein!", Some("de"), t0 + Duration::from_secs(4)),
            ConfirmationOutcome::Cancelled
        );

        // Ordinary dictation never accidentally confirms.
        assert_eq!(
            pending.handle_reply("Yes I will send the slides tomorrow", Some("en"), t0 + Duration::from_secs(1)),
            ConfirmationOutcome::Unrelated
        );

        // At or after TTL expiry, even explicit confirm expires.
        assert!(pending.is_expired(t0 + Duration::from_secs(8)));
        assert_eq!(
            pending.handle_reply("confirm", Some("en"), t0 + Duration::from_secs(8)),
            ConfirmationOutcome::Expired
        );
        assert_eq!(
            pending.confirm(t0 + Duration::from_secs(9)),
            ConfirmationOutcome::Expired
        );
        assert_eq!(pending.cancel(), ConfirmationOutcome::Cancelled);
    }

    #[test]
    fn dictation_safety_guard_rejects_long_prose_negation_and_entities() {
        let blocked = [
            "",
            "   ",
            "one two three four five six seven eight nine",
            "Add a new line and then type best regards.",
            "Send $25 to Mateo for the tickets.",
            "Don't delete that.",
            "Do not send this.",
            "Never undo that.",
            "Send it. Then call Bob.",
            "\"Ship it\" is not a plan.",
            "Email jane.doe@example.com about the invoice.",
            "The build failed on line 42 of main.rs.",
            "Please send this after the meeting.",
            "Delete that because it was wrong.",
            "我想切换到英文模式写邮件给我的同事然后发送给团队所有人",
            "不要删除那句话",
        ];
        for text in blocked {
            assert!(
                !passes_dictation_safety_guard(text, DEFAULT_MAX_COMMAND_WORDS),
                "safety guard should reject {text:?}"
            );
        }

        let allowed = [
            "Please send this.",
            "Erase that last sentence.",
            "Could you start a new paragraph?",
            "Hey Cadence, switch language to French!",
            "お願いします 送信して",
        ];
        for text in allowed {
            assert!(
                passes_dictation_safety_guard(text, DEFAULT_MAX_COMMAND_WORDS),
                "safety guard should allow {text:?}"
            );
        }
    }

    #[test]
    fn lexical_classifier_understands_natural_english_and_multilingual_paraphrases() {
        let clf = LexicalIntentClassifier::default();
        let gate = ConfidenceGate::default();

        // Natural destructive commands -> classified with high confidence, gated to Confirm!
        for (text, lang, expected) in [
            ("Please send this.", Some("en"), Command::Send),
            ("Could you please send this message?", Some("en"), Command::Send),
            ("Go ahead and send it.", Some("en"), Command::Send),
            ("Erase that last sentence.", Some("en"), Command::DeleteThat),
            ("Can you delete the last sentence please?", Some("en"), Command::DeleteThat),
            ("Please undo.", Some("en"), Command::Undo),
            ("Bitte schick das ab.", Some("de"), Command::Send),
            ("Efface la dernière phrase s'il te plaît.", Some("fr"), Command::DeleteThat),
            ("Por favor envía esto.", Some("es"), Command::Send),
            ("请帮我删除最后一句。", Some("zh"), Command::DeleteThat),
            ("今の文を削除してください。", Some("ja"), Command::DeleteThat),
        ] {
            let pred = clf
                .classify(text, lang)
                .unwrap_or_else(|| panic!("expected prediction for {text:?} ({lang:?})"));
            assert_eq!(pred.command, expected, "wrong command for {text:?}");
            assert_eq!(pred.source, IntentSource::Lexical);
            let (verdict, risk) = gate.evaluate(&pred.command, pred.confidence);
            assert_eq!(risk, IntentRisk::Destructive);
            assert_eq!(verdict, Verdict::Confirm, "{text:?} must require confirmation");
        }

        // Natural safe commands -> Act immediately above 0.85.
        for (text, lang, expected) in [
            ("Start a new paragraph.", Some("en"), Command::NewParagraph),
            ("Could you start a new paragraph please?", Some("en"), Command::NewParagraph),
            ("Go to the next line.", Some("en"), Command::NewLine),
            ("Highlight the last sentence.", Some("en"), Command::SelectLastSentence),
            ("Capitalize the last word.", Some("en"), Command::CapitalizeThat),
            ("Pause dictation please.", Some("en"), Command::StopListening),
            ("Switch language to French.", Some("en"), Command::SwitchLanguage(Some("fr".into()))),
            ("Commence un nouveau paragraphe.", Some("fr"), Command::NewParagraph),
            ("Inicia un nuevo párrafo por favor.", Some("es"), Command::NewParagraph),
            ("开始新段落。", Some("zh"), Command::NewParagraph),
        ] {
            let pred = clf
                .classify(text, lang)
                .unwrap_or_else(|| panic!("expected prediction for {text:?} ({lang:?})"));
            assert_eq!(pred.command, expected, "wrong command for {text:?}");
            let (verdict, risk) = gate.evaluate(&pred.command, pred.confidence);
            assert_eq!(risk, IntentRisk::Safe);
            assert_eq!(verdict, Verdict::Act, "safe {text:?} should Act (conf={})", pred.confidence);
        }

        // Hedged safe command drops into Confirm band rather than auto-acting.
        let hedged = clf
            .classify("Maybe start a new paragraph.", Some("en"))
            .expect("expected hedged prediction");
        assert_eq!(hedged.command, Command::NewParagraph);
        assert_eq!(
            gate.evaluate(&hedged.command, hedged.confidence),
            (Verdict::Confirm, IntentRisk::Safe)
        );
    }

    #[test]
    fn lexical_classifier_rejects_dictation_and_near_misses() {
        let clf = LexicalIntentClassifier::default();
        let non_commands = [
            ("Hi Priya, thanks for the notes.", Some("en")),
            ("Send $25 to Mateo for the tickets.", Some("en")),
            ("send twenty five dollars to Mateo for the tickets", Some("en")),
            ("Add a new line and then type best regards.", Some("en")),
            ("Undo that change.", Some("en")),
            ("Don't delete that file.", Some("en")),
            ("Don't delete that.", Some("en")),
            ("Do not send this.", Some("en")),
            ("Switch to dark mode.", Some("en")),
            ("Switch to it later.", Some("en")),
            ("Send the report to Alice.", Some("en")),
            ("Delete that file.", Some("en")),
            ("Cadence's undo buffer", Some("en")),
            ("Je vais envoyer le mail", Some("fr")),
            ("Bitte mach eine neue Zeile am Ende", Some("de")),
            ("今日は新しい段落を書きます", Some("ja")),
            ("Voy a dejar de escuchar la radio", Some("es")),
            ("我想切换到英文模式写邮件", Some("zh")),
            // Cross-language isolation when locked to English:
            ("Commence un nouveau paragraphe.", Some("en")),
        ];

        for (text, lang) in non_commands {
            assert_eq!(
                clf.classify(text, lang),
                None,
                "false positive for ({lang:?}, {text:?})"
            );
        }
    }

    #[test]
    fn onnx_helpers_softmax_label_mapping_tokenizer_and_graceful_fallback() {
        // Temperature-calibrated softmax sums to 1 and sharpens/softens properly.
        let probs_t1 = softmax_calibrated(&[2.0, 0.0, -1.0], 1.0);
        let sum: f32 = probs_t1.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);
        assert!(probs_t1[0] > 0.80);

        let probs_t2 = softmax_calibrated(&[2.0, 0.0, -1.0], 2.0);
        assert!(probs_t2[0] < probs_t1[0]);

        // Label mapping.
        assert_eq!(parse_intent_label("none", "hello", Some("en")), None);
        assert_eq!(parse_intent_label("send", "please send", Some("en")), Some(Command::Send));
        assert_eq!(
            parse_intent_label("delete_that", "erase it", Some("en")),
            Some(Command::DeleteThat)
        );
        assert_eq!(
            parse_intent_label("switch_language", "switch to french", Some("en")),
            Some(Command::SwitchLanguage(Some("fr".into())))
        );
        assert_eq!(
            parse_intent_label("switch_language", "switch to dark mode", Some("en")),
            None
        );
        assert_eq!(
            parse_intent_label("switch_language:auto", "auto", Some("en")),
            Some(Command::SwitchLanguage(None))
        );

        // WordPiece tokenizer handles full tokens, subwords, and unknown fallback cleanly.
        let mut vocab = HashMap::new();
        vocab.insert("[CLS]".into(), 101);
        vocab.insert("[SEP]".into(), 102);
        vocab.insert("[UNK]".into(), 100);
        vocab.insert("send".into(), 200);
        vocab.insert("para".into(), 201);
        vocab.insert("##graph".into(), 202);
        let cfg = OnnxIntentConfig {
            vocab: Some(vocab),
            ..Default::default()
        };
        let tok = WordPieceTokenizer::from_config(&cfg, Path::new(".")).unwrap();
        let (ids, mask, types) = tok.encode("Send paragraph!");
        assert_eq!(ids, vec![101, 200, 201, 202, 100, 102]);
        assert_eq!(mask, vec![1; 6]);
        assert_eq!(types, vec![0; 6]);

        // Missing ONNX model falls back gracefully without panicking.
        let missing = Path::new("/nonexistent/cadence-intent-test");
        assert!(find_model_path(missing, missing).is_none());
        assert!(OnnxIntentClassifier::load_optional(missing, missing).is_none());
        assert!(OnnxIntentClassifier::load(&missing.join(MODEL_FILENAME)).is_err());

        let hybrid = HybridIntentClassifier::load_or_lexical(missing, missing);
        assert!(!hybrid.has_onnx_model());
        let pred = hybrid
            .classify("Please send this.", Some("en"))
            .expect("hybrid should fall back to lexical");
        assert_eq!(pred.command, Command::Send);
        assert_eq!(pred.source, IntentSource::Lexical);
    }
}
