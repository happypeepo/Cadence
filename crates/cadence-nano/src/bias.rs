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
}

impl BiasTrie {
    /// Builds a prefix trie from `terms` using `tokenizer`.
    /// Empty or invalid inputs produce an empty trie with zero heap allocation.
    pub fn build(tokenizer: &Tokenizer, terms: &[String], beta: f32) -> Self {
        if terms.is_empty() || !beta.is_finite() || beta <= 0.0 {
            return Self { nodes: Vec::new(), beta: 0.0 };
        }
        let mut trie = Self { nodes: Vec::new(), beta };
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

    /// Builds a trie directly from pre-tokenized ID sequences (useful for unit tests).
    pub fn from_sequences(sequences: &[&[u32]], beta: f32) -> Self {
        if sequences.is_empty() || !beta.is_finite() || beta <= 0.0 {
            return Self { nodes: Vec::new(), beta: 0.0 };
        }
        let mut trie = Self { nodes: Vec::new(), beta };
        for seq in sequences {
            trie.insert_ids(seq);
        }
        trie
    }

    fn insert_ids(&mut self, ids: &[u32]) {
        if ids.is_empty() {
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

    /// Returns `argmax_i (logits[i] + boost[i])` for the current trie `state`,
    /// where root children and (if `state != 0`) `state` children each receive `+beta`.
    /// Exact for all `beta >= 0` with zero heap allocation.
    pub fn apply_argmax(&self, logits: &[f32], state: usize) -> u32 {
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
        let mut consider = |node: usize| {
            if let Some(n) = self.nodes.get(node) {
                for &(tok, _) in &n.children {
                    if let Some(&v) = logits.get(tok as usize) {
                        let boosted = v + self.beta;
                        if boosted > best_val {
                            best_val = boosted;
                            best_id = tok;
                        }
                    }
                }
            }
        };
        consider(0);
        if state != 0 {
            consider(state);
        }
        best_id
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
}
