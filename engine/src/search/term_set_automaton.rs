//! A [`tantivy_fst::Automaton`] that matches exactly a finite set of byte
//! strings, as a byte trie.
//!
//! Driving tantivy's term-dictionary walk with it visits only the FST branches
//! that spell one of the set's strings — the walk IS the existence check, and
//! with a `MatchedTermsSink` attached the surviving forms come back with the
//! search.

use tantivy_fst::Automaton;

#[derive(Debug, Clone, Copy)]
struct TrieNode {
    /// Start of this node's edges in `edges`.
    edges_start: u32,
    /// Number of edges.
    edges_len: u32,
    /// OR of the tags of the set's strings that end at this node; 0 = none
    /// ends here. Plain sets tag every string [`SetAutomaton::MATCH`].
    flags: u8,
}

/// Byte-trie automaton over a finite string set. Cheap to clone is not needed
/// (tantivy wraps automatons in `Arc`), but construction is O(total bytes).
#[derive(Debug)]
pub struct SetAutomaton {
    nodes: Vec<TrieNode>,
    /// Flat, per-node-sorted edge list: (byte, target node index).
    edges: Vec<(u8, u32)>,
    /// When true, the canonical quote byte `"` is transparent: from any
    /// state it is skipped (self-loop), so indexed terms match with or
    /// without geresh/gershayim (התעלם מגרשיים).
    transparent_quotes: bool,
}

impl SetAutomaton {
    /// Builds the trie from the given strings.
    pub fn from_strings<S: AsRef<str>>(strings: impl IntoIterator<Item = S>) -> SetAutomaton {
        Self::from_bytes(strings.into_iter().map(|s| s.as_ref().as_bytes().to_vec()))
    }

    /// Builds the trie from byte strings.
    pub fn from_bytes<B: AsRef<[u8]>>(strings: impl IntoIterator<Item = B>) -> SetAutomaton {
        Self::from_tagged_bytes(strings.into_iter().map(|s| (s, Self::MATCH)))
    }

    /// Builds the trie from strings that each carry a non-zero tag; a node
    /// where several strings end holds the OR of their tags (composite walks
    /// read them with [`SetAutomaton::node_flags`]). As an automaton on its
    /// own, a node matches when its tags include [`SetAutomaton::MATCH`].
    pub fn from_tagged<S: AsRef<str>>(strings: impl IntoIterator<Item = (S, u8)>) -> SetAutomaton {
        Self::from_tagged_bytes(
            strings
                .into_iter()
                .map(|(s, tag)| (s.as_ref().as_bytes().to_vec(), tag)),
        )
    }

    fn from_tagged_bytes<B: AsRef<[u8]>>(strings: impl IntoIterator<Item = (B, u8)>) -> SetAutomaton {
        // Build with per-node edge vecs first, then flatten.
        struct Building {
            edges: Vec<(u8, u32)>,
            flags: u8,
        }
        let mut building: Vec<Building> = vec![Building {
            edges: Vec::new(),
            flags: 0,
        }];
        for (s, tag) in strings {
            let mut node = 0usize;
            for &b in s.as_ref() {
                node = match building[node].edges.iter().find(|(eb, _)| *eb == b) {
                    Some(&(_, target)) => target as usize,
                    None => {
                        let target = building.len();
                        building[node].edges.push((b, target as u32));
                        building.push(Building {
                            edges: Vec::new(),
                            flags: 0,
                        });
                        target
                    }
                };
            }
            building[node].flags |= tag;
        }
        let mut nodes = Vec::with_capacity(building.len());
        let mut edges = Vec::new();
        for b in &mut building {
            b.edges.sort_unstable_by_key(|&(byte, _)| byte);
            nodes.push(TrieNode {
                edges_start: edges.len() as u32,
                edges_len: b.edges.len() as u32,
                flags: b.flags,
            });
            edges.extend_from_slice(&b.edges);
        }
        SetAutomaton {
            nodes,
            edges,
            transparent_quotes: false,
        }
    }

    /// Makes the canonical quote byte `"` transparent (skipped from any
    /// state): רמבם matches the indexed רמב"ם and vice versa. The index's
    /// tokenizer normalizes all quote forms (" ' ׳ ״) to '"', so only this
    /// one byte needs skipping. Candidate strings should be quote-stripped
    /// when this is on.
    pub fn with_transparent_quotes(mut self) -> SetAutomaton {
        self.transparent_quotes = true;
        self
    }

    /// Root node index (for composite walks).
    pub(crate) const ROOT: u32 = 0;

    /// The tag of a plain set's strings.
    pub const MATCH: u8 = 1;

    /// Whether `node` completes one of the set's strings (tag [`Self::MATCH`]).
    #[inline]
    pub(crate) fn node_is_match(&self, node: u32) -> bool {
        self.nodes[node as usize].flags & Self::MATCH != 0
    }

    /// The OR of the tags of the strings ending at `node` (0: none).
    #[inline]
    pub(crate) fn node_flags(&self, node: u32) -> u8 {
        self.nodes[node as usize].flags
    }

    /// The outgoing edges of `node`, sorted by byte (for composite walks
    /// that step by whole characters, e.g. the typo edits).
    #[inline]
    pub(crate) fn edges(&self, node: u32) -> &[(u8, u32)] {
        let n = self.nodes[node as usize];
        &self.edges[n.edges_start as usize..(n.edges_start + n.edges_len) as usize]
    }

    #[inline]
    pub(crate) fn step(&self, node: u32, byte: u8) -> Option<u32> {
        let n = self.nodes[node as usize];
        let edges =
            &self.edges[n.edges_start as usize..(n.edges_start + n.edges_len) as usize];
        edges
            .binary_search_by_key(&byte, |&(b, _)| b)
            .ok()
            .map(|i| edges[i].1)
    }
}

impl Automaton for SetAutomaton {
    /// Current trie node; `None` is the dead state.
    type State = Option<u32>;

    fn start(&self) -> Option<u32> {
        Some(0)
    }

    fn is_match(&self, state: &Option<u32>) -> bool {
        state.is_some_and(|node| self.node_is_match(node))
    }

    fn accept(&self, state: &Option<u32>, byte: u8) -> Option<u32> {
        state.and_then(|node| {
            self.step(node, byte).or({
                if self.transparent_quotes && crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                    Some(node)
                } else {
                    None
                }
            })
        })
    }

    fn can_match(&self, state: &Option<u32>) -> bool {
        state.is_some()
    }

    fn will_always_match(&self, _state: &Option<u32>) -> bool {
        false
    }
}

pub mod explicit_terms {
//! A query over an explicit list of index terms (already expanded and
//! capped elsewhere, e.g. through the FM-index sidecar). Runs as the same
//! [`AutomatonWeight`] the walks use, over a [`SetAutomaton`] of the terms,
//! so the sink reports exactly these terms and it serves as a span slot.

use std::sync::Arc;

use tantivy::query::{AutomatonWeight, EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight};
use tantivy::schema::Field;

use crate::SetAutomaton;

/// "Any of these exact terms".
#[derive(Debug, Clone)]
pub struct ExactTermsQuery {
    field: Field,
    terms: Vec<Vec<u8>>,
    matched_terms_sink: Option<MatchedTermsSink>,
}

impl ExactTermsQuery {
    /// `terms`: index term bytes (UTF-8 of the normalized words).
    pub fn new(field: Field, terms: Vec<Vec<u8>>) -> ExactTermsQuery {
        ExactTermsQuery {
            field,
            terms,
            matched_terms_sink: None,
        }
    }

    /// Collects the terms present in the index into `sink` during the search.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }

    /// The terms.
    pub fn terms(&self) -> &[Vec<u8>] {
        &self.terms
    }

    fn automaton_weight(&self) -> AutomatonWeight<SetAutomaton> {
        let automaton = SetAutomaton::from_bytes(self.terms.iter().map(|t| t.as_slice()));
        let mut weight = AutomatonWeight::new(self.field, automaton);
        if let Some(sink) = &self.matched_terms_sink {
            weight.set_matched_terms_sink(sink.clone());
        }
        weight
    }

    /// This list as a span slot.
    pub fn span_slot(&self) -> Arc<dyn SpanTermSource> {
        Arc::new(self.automaton_weight())
    }
}

impl Query for ExactTermsQuery {
    fn weight(&self, _enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(self.automaton_weight()))
    }
}
}
