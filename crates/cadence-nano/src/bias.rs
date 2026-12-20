//! BPE prefix-trie logit biasing for vocabulary hints during greedy decoding.
//!
//! Stores a flat `Vec<TrieNode>` over tokenizer piece IDs. When no terms are active,
//! `nodes` is empty (zero heap allocation) and the decoder skips biasing completely.

use tokenizers::Tokenizer;

/// Default logit boost applied to active prefix-trie continuations.
pub const DEFAULT_BETA: f32 = 2.0;

#[derive(Clone, Debug, Default)]
struct TrieNode {
    /// Sorted `(token_id, child_node_idx)` pairs.
    children: Vec<(u32, usize)>,
    terminal: bool,
}

#[derive(Clone, Debug, Default)]
pub struct BiasTrie {
    nodes: Vec<TrieNode>,
    beta: f32,
    eos_token: Option<u32>,
    /// Sorted, deduplicated token IDs whose piece starts with `▁` or ends with whitespace/punctuation.
    word_boundary_tokens: Vec<u32>,
}

fn is_boundary_piece(piece: &str) -> bool {
    piece.starts_with('▁')
        || piece.chars().last().is_some_and(|c| {
            c.is_whitespace()
                || c.is_ascii_punctuation()
                || matches!(
                    c,
                    '。' | '、'
                        | '，'
                        | '．'
                        | '！'
                        | '？'
                        | '：'
                        | '；'
                        | '—'
                        | '–'
                        | '…'
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                        | '（'
                        | '）'
                )
        })
}

fn strip_leading_space_pieces<'a>(ids: &'a [u32], tokens: &'a [String]) -> (&'a [u32], &'a [String]) {
    let mut start = 0;
    while start < tokens.len() && matches!(tokens[start].as_str(), "▁" | " ") {
        start += 1;
    }
    (&ids[start..], &tokens[start..])
}

fn should_keep_guarded_term(ids: &[u32], tokens: &[String], eos_token: u32) -> bool {
    if ids.is_empty() || tokens.is_empty() || ids.contains(&eos_token) {
        return false;
    }
    let root = &tokens[0];
    if root.chars().filter(|c| c.is_alphanumeric()).count() >= 2 {
        return true;
    }
    // Allow single-piece terms with at least two non-space chars even if non-alnum.
    ids.len() == 1 && root.trim_start_matches(['▁', ' ']).chars().count() >= 2
}

impl BiasTrie {
    /// Builds a prefix trie from `terms` using `tokenizer`.
    /// Empty or invalid inputs produce an empty trie with zero heap allocation.
    pub fn build(tokenizer: &Tokenizer, terms: &[String], beta: f32) -> Self {
        if terms.is_empty() || !beta.is_finite() || beta <= 0.0 {
            return Self::default();
        }
        let mut trie = Self { nodes: Vec::new(), beta, eos_token: None, word_boundary_tokens: Vec::new() };
        for raw in terms {
            let term = raw.trim();
            if term.is_empty() || term.chars().any(char::is_control) {
                continue;
            }
            if let Ok(enc) = tokenizer.encode(term, false) {
                trie.insert_ids(enc.get_ids());
            }
        }
        trie
    }

    /// Builds a guarded prefix trie that strips bare leading `"▁"`/`" "` pieces (CJK/Cyrillic),
    /// skips terms whose root piece has `< 2` alphanumeric chars unless it is a single multi-char
    /// piece, never inserts or boosts `eos_token`, and tracks `word_boundary_tokens`.
    pub fn build_guarded(tokenizer: &Tokenizer, terms: &[String], beta: f32, eos_token: u32) -> Self {
        if terms.is_empty() || !beta.is_finite() || beta <= 0.0 {
            return Self::default();
        }
        let mut trie = Self {
            nodes: Vec::new(),
            beta,
            eos_token: Some(eos_token),
            word_boundary_tokens: Vec::new(),
        };
        for raw in terms {
            let term = raw.trim();
            if term.is_empty() || term.chars().any(char::is_control) {
                continue;
            }
            if let Ok(enc) = tokenizer.encode(term, false) {
                let (ids, tokens) = strip_leading_space_pieces(enc.get_ids(), enc.get_tokens());
                if should_keep_guarded_term(ids, tokens, eos_token) {
                    trie.insert_ids(ids);
                }
            }
        }
        if trie.is_empty() {
            return Self::default();
        }
        let mut boundaries: Vec<u32> = tokenizer
            .get_vocab(true)
            .into_iter()
            .filter(|(piece, _)| is_boundary_piece(piece))
            .map(|(_, id)| id)
            .collect();
        boundaries.sort_unstable();
        boundaries.dedup();
        trie.word_boundary_tokens = boundaries;
        trie
    }

    /// Builds a trie directly from pre-tokenized ID sequences (useful for unit tests).
    pub fn from_sequences(sequences: &[&[u32]], beta: f32) -> Self {
        if sequences.is_empty() || !beta.is_finite() || beta <= 0.0 {
            return Self::default();
        }
        let mut trie = Self { nodes: Vec::new(), beta, eos_token: None, word_boundary_tokens: Vec::new() };
        for seq in sequences {
            trie.insert_ids(seq);
        }
        trie
    }

    fn insert_ids(&mut self, ids: &[u32]) {
        if ids.is_empty() || self.eos_token.is_some_and(|eos| ids.contains(&eos)) {
            return;
        }
        if self.nodes.is_empty() {
            self.nodes.push(TrieNode::default());
        }
        let mut cur = 0usize;
        for &tok in ids {
            cur = match self.nodes[cur].children.binary_search_by_key(&tok, |(id, _)| *id) {
                Ok(pos) => self.nodes[cur].children[pos].1,
                Err(pos) => {
                    let next = self.nodes.len();
                    self.nodes.push(TrieNode::default());
                    self.nodes[cur].children.insert(pos, (tok, next));
                    next
                }
            };
        }
        self.nodes[cur].terminal = true;
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn beta(&self) -> f32 {
        self.beta
    }

    /// Returns whether emitting `token` leaves the decoder at a word boundary where root boosts may fire.
    pub fn is_word_boundary(&self, token: u32) -> bool {
        self.word_boundary_tokens.binary_search(&token).is_ok()
    }

    /// Advances the trie state after emitting `token`.
    pub fn step(&self, state: usize, token: u32) -> usize {
        if self.is_empty() {
            return 0;
        }
        if let Some(next) = self.child(state, token) {
            return next;
        }
        if state != 0 {
            if let Some(next) = self.child(0, token) {
                return next;
            }
        }
        0
    }

    fn child(&self, node: usize, token: u32) -> Option<usize> {
        let children = &self.nodes.get(node)?.children;
        children.binary_search_by_key(&token, |(id, _)| *id).ok().map(|p| children[p].1)
    }

    /// Writes sorted, deduplicated active candidate token IDs into `out`.
    /// Root boosts only activate at word boundaries (`state == 0 && at_boundary`);
    /// continuation boosts (`state != 0`) apply along matched prefixes without root pollution.
    pub fn sparse_boost(&self, state: usize, at_boundary: bool, out: &mut Vec<u32>) {
        out.clear();
        if self.is_empty() {
            return;
        }
        let node_idx = if state == 0 {
            if !at_boundary {
                return;
            }
            0
        } else {
            state
        };
        if let Some(n) = self.nodes.get(node_idx) {
            for &(tok, _) in &n.children {
                if self.eos_token != Some(tok) {
                    out.push(tok);
                }
            }
        }
    }

    /// Selects the winning token ID given GPU-computed `(base_id, base_val)` and the gathered
    /// logits for `candidates` (produced by `sparse_boost`).
    pub fn pick_best(&self, base_id: u32, base_val: f32, candidates: &[u32], candidate_vals: &[f32]) -> u32 {
        let mut best_id = base_id;
        let mut best_val = base_val;
        for (&tok, &v) in candidates.iter().zip(candidate_vals.iter()) {
            if self.eos_token == Some(tok) {
                continue;
            }
            let boosted = v + self.beta;
            if boosted > best_val {
                best_val = boosted;
                best_id = tok;
            }
        }
        best_id
    }

    /// Returns `argmax_i (logits[i] + boost[i])` for `(state, at_boundary)` with zero double-boosting.
    pub fn apply_argmax_with_boundary(&self, logits: &[f32], state: usize, at_boundary: bool) -> u32 {
        if logits.is_empty() {
            return 0;
        }
        let mut best_id = 0u32;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &v) in logits.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_id = i as u32;
            }
        }
        if self.is_empty() {
            return best_id;
        }
        let mut candidates = Vec::new();
        self.sparse_boost(state, at_boundary, &mut candidates);
        for tok in candidates {
            if let Some(&v) = logits.get(tok as usize) {
                let boosted = v + self.beta;
                if boosted > best_val {
                    best_val = boosted;
                    best_id = tok;
                }
            }
        }
        best_id
    }

    /// Returns `argmax_i (logits[i] + boost[i])` for the current trie `state`,
    /// treating `state == 0` as a word boundary.
    pub fn apply_argmax(&self, logits: &[f32], state: usize) -> u32 {
        self.apply_argmax_with_boundary(logits, state, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_trie_uses_zero_nodes_and_matches_plain_argmax() {
        let trie = BiasTrie::from_sequences(&[], 2.0);
        assert!(trie.is_empty());
        assert_eq!(trie.nodes.capacity(), 0);
        assert_eq!(trie.step(0, 5), 0);
        assert_eq!(trie.apply_argmax(&[0.1, 2.5, 1.0, 2.4], 0), 1);
    }

    #[test]
    fn trie_boosts_root_and_continuations_and_resets_on_mismatch() {
        // Two sequences: [1, 2, 3] and [1, 4]
        let trie = BiasTrie::from_sequences(&[&[1, 2, 3], &[1, 4]], 2.0);
        assert!(!trie.is_empty());

        // At root, token 1 is boosted by +2.0: 0.5 + 2.0 = 2.5 > 2.0 (token 0).
        let tok0 = trie.apply_argmax(&[2.0, 0.5, 0.0, 0.0, 0.0], 0);
        assert_eq!(tok0, 1);
        let s1 = trie.step(0, tok0);
        assert_ne!(s1, 0);

        // At state s1 (after [1]), tokens 2 and 4 are boosted, plus root token 1.
        // Token 2 (0.6 + 2.0 = 2.6) beats unboosted token 0 (2.0) and token 4 (0.2 + 2.0 = 2.2).
        let tok1 = trie.apply_argmax(&[2.0, 0.0, 0.6, 0.0, 0.2], s1);
        assert_eq!(tok1, 2);
        let s2 = trie.step(s1, tok1);
        assert_ne!(s2, 0);

        // At state s2 (after [1, 2]), token 3 is boosted.
        let tok2 = trie.apply_argmax(&[2.0, 0.0, 0.0, 0.5, 0.0], s2);
        assert_eq!(tok2, 3);
        let s3 = trie.step(s2, tok2);
        assert_ne!(s3, 0);

        // Mismatch token 0 resets back to root.
        assert_eq!(trie.step(s2, 0), 0);
        // Restarting a root token from mid-prefix transitions directly into root's child.
        assert_eq!(trie.step(s2, 1), s1);
    }

    #[test]
    fn overlapping_root_and_state_token_is_not_double_boosted() {
        // Sequence [1, 1]: token 1 is both a root child and a child of state after [1].
        let trie = BiasTrie::from_sequences(&[&[1, 1]], 2.0);
        let s1 = trie.step(0, 1);
        // Token 0 has 3.5, token 1 has 1.0 -> with single +2.0 boost (3.0), token 0 must still win.
        // If double-boosted (+4.0 -> 5.0), token 1 would wrongly win.
        assert_eq!(trie.apply_argmax(&[3.5, 1.0], s1), 0);
    }

    fn test_tokenizer() -> Tokenizer {
        // Use a Unigram tokenizer so multi-char pieces encode deterministically without listing char merges.
        let json = r#"{
            "version": "1.0",
            "model": {
                "type": "Unigram",
                "unk_id": 0,
                "vocab": [
                    ["<unk>", -10.0],
                    ["▁", -5.0],
                    ["▁S", -1.0],
                    ["io", -1.0],
                    ["bhan", -1.0],
                    ["▁cad", -1.0],
                    ["ence", -1.0],
                    ["▁K", -1.0],
                    ["uber", -1.0],
                    ["東京", -1.0],
                    ["<|endoftext|>", -1.0],
                    ["▁API", -1.0],
                    ["▁hi", -1.0],
                    ["s", -1.0],
                    [".", -1.0],
                    ["▁C", -1.0],
                    ["+", -1.0]
                ]
            },
            "pre_tokenizer": {"type": "Metaspace", "replacement": "▁", "add_prefix_space": true}
        }"#;
        Tokenizer::from_bytes(json.as_bytes()).unwrap()
    }

    #[test]
    fn build_guarded_blocks_bare_and_single_char_roots_and_strips_leading_space() {
        let tok = test_tokenizer();
        let terms = vec![
            "Siobhan".into(),   // ▁S + io + bhan -> root < 2 alnum -> skipped
            "Kuber".into(),     // ▁K + uber -> root < 2 alnum -> skipped
            "C++".into(),       // ▁C + + + + -> root < 2 alnum -> skipped
            "▁".into(),         // bare ▁ -> skipped
            "S".into(),         // single-char ▁S -> skipped
            "東京".into(),      // ▁ + 東京 -> stripped to [東京] -> kept (single multi-char piece)
            "cadence".into(),   // ▁cad + ence -> kept
            "API".into(),       // ▁API -> kept (single multi-char piece)
        ];
        let trie = BiasTrie::build_guarded(&tok, &terms, 2.0, 10);
        assert!(!trie.is_empty());

        let mut cands = Vec::new();
        trie.sparse_boost(0, true, &mut cands);
        // Must contain only 東京 (9), ▁cad (5), ▁API (11) — sorted & deduped.
        assert_eq!(cands, vec![5, 9, 11]);
    }

    #[test]
    fn build_guarded_never_inserts_or_boosts_eos_token() {
        let tok = test_tokenizer();
        let terms = vec!["<|endoftext|>".into(), "cadence".into()];
        let trie = BiasTrie::build_guarded(&tok, &terms, 2.0, 10);
        let mut cands = Vec::new();
        trie.sparse_boost(0, true, &mut cands);
        assert!(!cands.contains(&10));
        assert_eq!(cands, vec![5]);

        // Direct EOS sequence in a guarded trie must also never be inserted or boosted.
        let direct = BiasTrie::build_guarded(&tok, &["API".into()], 2.0, 11);
        assert!(direct.is_empty());
        direct.sparse_boost(0, true, &mut cands);
        assert!(cands.is_empty());
    }

    #[test]
    fn word_boundary_guard_and_sparse_boost_parity() {
        let tok = test_tokenizer();
        let trie = BiasTrie::build_guarded(&tok, &["cadence".into(), "API".into()], 2.5, 10);

        // Tokens starting with ▁ or ending with whitespace/punctuation are boundaries.
        assert!(trie.is_word_boundary(12)); // ▁hi
        assert!(trie.is_word_boundary(14)); // .
        assert!(!trie.is_word_boundary(13)); // s (mid-word)
        assert!(!trie.is_word_boundary(6)); // ence

        let mut cands = Vec::new();
        // Root at boundary activates root boosts.
        trie.sparse_boost(0, true, &mut cands);
        assert_eq!(cands, vec![5, 11]);

        // Root NOT at boundary activates nothing.
        trie.sparse_boost(0, false, &mut cands);
        assert!(cands.is_empty());

        // Mid-prefix continuation boosts apply regardless of at_boundary, without polluting with root boosts.
        let s1 = trie.step(0, 5); // after ▁cad
        assert_ne!(s1, 0);
        trie.sparse_boost(s1, false, &mut cands);
        assert_eq!(cands, vec![6]);
        trie.sparse_boost(s1, true, &mut cands);
        assert_eq!(cands, vec![6]);

        // Sparse boost selection matches full-vocab argmax on every (state, at_boundary) case.
        let logits: Vec<f32> = (0..17).map(|i| if i == 0 { 1.0 } else { (i as f32) * 0.1 - 0.5 }).collect();
        let (base_id, base_val) = logits
            .iter()
            .enumerate()
            .fold((0u32, f32::NEG_INFINITY), |b, (i, &v)| if v > b.1 { (i as u32, v) } else { b });
        for (st, boundary) in [(0, true), (0, false), (s1, true), (s1, false)] {
            trie.sparse_boost(st, boundary, &mut cands);
            let vals: Vec<f32> = cands.iter().map(|&id| logits[id as usize]).collect();
            let sparse = trie.pick_best(base_id, base_val, &cands, &vals);
            let full = trie.apply_argmax_with_boundary(&logits, st, boundary);
            assert_eq!(sparse, full, "state={st} boundary={boundary}");
        }
    }
}
