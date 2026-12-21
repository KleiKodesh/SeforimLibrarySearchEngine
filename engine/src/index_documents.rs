//! A generic documents index over a host-declared schema ([`crate::index_schema`]).
//!
//! The engine knows nothing about what a document is: the host declares the
//! fields, feeds documents as field values, and searches with a query tree
//! that names its fields. A search returns EVERY match (no cap), with the
//! fast-field values, the positions of the terms and the scores the host
//! asked for; all ranking is the host's.

use std::collections::BTreeMap;
use std::fs;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tantivy::postings::Postings;
use tantivy::query::{
    AllQuery, BooleanQuery, BoostQuery, ConstScoreQuery, EnableScoring, FuzzyTermQuery, Occur, Query, RangeQuery,
    RegexQuery, TermQuery, TermSetQuery, Weight,
};
use tantivy::schema::{Facet, Field, IndexRecordOption, OwnedValue, TantivyDocument};
use tantivy::tokenizer::{PreTokenizedString, Token};
use tantivy::{DocAddress, DocSet, Index, IndexReader, IndexWriter, ReloadPolicy, Term, TERMINATED};

use crate::index_schema::{FieldSpec, FieldType, ResolvedSchema, SchemaSpec};
use crate::search::CancelToken;
use crate::{Error, Result};

/// A compact binary batch of documents to add (formerly documents/batch.rs).
mod batch {
    // A compact binary batch of documents to add: each distinct string sent once, field names
    // once per batch, numbers as varints. The host writes it straight from its own values (no
    // value tree, no per-word map); the engine decodes it into the same [`InputValue`]s the
    // wire documents become and adds them through the same path, so a document indexes alike
    // either way.
    //
    // Layout (little-endian; `varint` = unsigned LEB128, `zigzag` = signed LEB128 zigzag):
    // ```text
    // "SDB1"
    // varint string_count, then per string: varint byte_length, UTF-8 bytes
    // varint field_count,  then per field:  varint string index of its name
    // varint doc_count,    then per document:
    //     varint value_count, then per value: varint field index, u8 kind, payload
    //         kind 0 u64     varint
    //         kind 1 i64     zigzag
    //         kind 2 f64     8 bytes
    //         kind 3 string  varint string index
    //         kind 4 tokens  varint string index of the stored text, varint token_count,
    //                        then per token a varint string index (position = its index)
    // ```
    // A field given several values in one document adds each (as a wire array does).

    use super::{DocWriter, HostToken, HostTokens, InputValue};
    use crate::{Error, Result};
    use tantivy::schema::TantivyDocument;

    const MAGIC: &[u8; 4] = b"SDB1";
    const KIND_U64: u8 = 0;
    const KIND_I64: u8 = 1;
    const KIND_F64: u8 = 2;
    const KIND_STR: u8 = 3;
    const KIND_TOKENS: u8 = 4;

    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }

    fn malformed(what: &str) -> Error {
        Error::Unsupported(format!("document batch: {what}"))
    }

    impl<'a> Reader<'a> {
        fn byte(&mut self) -> Result<u8> {
            let b = *self
                .bytes
                .get(self.at)
                .ok_or_else(|| malformed("ends early"))?;
            self.at += 1;
            Ok(b)
        }

        fn varint(&mut self) -> Result<u64> {
            let mut value = 0u64;
            for shift in (0..64).step_by(7) {
                let b = self.byte()?;
                value |= u64::from(b & 0x7f) << shift;
                if b & 0x80 == 0 {
                    return Ok(value);
                }
            }
            Err(malformed("varint too long"))
        }

        fn index(&mut self, len: usize, what: &str) -> Result<usize> {
            let i = self.varint()? as usize;
            if i < len {
                Ok(i)
            } else {
                Err(malformed(&format!("{what} index {i} out of range")))
            }
        }

        fn take(&mut self, n: usize) -> Result<&'a [u8]> {
            let end = self
                .at
                .checked_add(n)
                .filter(|&e| e <= self.bytes.len())
                .ok_or_else(|| malformed("ends early"))?;
            let slice = &self.bytes[self.at..end];
            self.at = end;
            Ok(slice)
        }
    }

    impl DocWriter {
        /// Adds every document of a batch (layout in this module's docs). Returns how many were
        /// added. The whole batch is decoded first, so a malformed batch adds nothing; a writer
        /// error while adding leaves the documents before it added until a rollback.
        pub fn add_batch(&mut self, bytes: &[u8]) -> Result<usize> {
            let mut r = Reader { bytes, at: 0 };
            if r.take(4)? != MAGIC {
                return Err(malformed("not a document batch (magic)"));
            }
            let string_count = r.varint()? as usize;
            let mut strings: Vec<&str> = Vec::with_capacity(string_count.min(bytes.len()));
            for _ in 0..string_count {
                let n = r.varint()? as usize;
                strings.push(
                    std::str::from_utf8(r.take(n)?).map_err(|_| malformed("a string is not UTF-8"))?,
                );
            }
            let field_count = r.varint()? as usize;
            let mut fields = Vec::with_capacity(field_count.min(bytes.len()));
            for _ in 0..field_count {
                let name = strings[r.index(strings.len(), "string")?];
                let (field, spec) = self.index.schema.field(name)?;
                fields.push((field, spec.clone()));
            }
            let doc_count = r.varint()? as usize;
            // Every document is decoded before any is added: a damaged batch adds nothing.
            let mut docs = Vec::with_capacity(doc_count.min(bytes.len()));
            for _ in 0..doc_count {
                let mut out = TantivyDocument::default();
                let value_count = r.varint()? as usize;
                for _ in 0..value_count {
                    let (field, spec) = &fields[r.index(fields.len(), "field")?];
                    let value = match r.byte()? {
                        KIND_U64 => InputValue::U64(r.varint()?),
                        KIND_I64 => {
                            let z = r.varint()?;
                            InputValue::I64(((z >> 1) as i64) ^ -((z & 1) as i64))
                        }
                        KIND_F64 => {
                            let b = r.take(8)?;
                            InputValue::F64(f64::from_le_bytes(b.try_into().expect("8 bytes")))
                        }
                        KIND_STR => {
                            InputValue::Str(strings[r.index(strings.len(), "string")?].to_owned())
                        }
                        KIND_TOKENS => {
                            let text = strings[r.index(strings.len(), "string")?].to_owned();
                            let n = r.varint()? as usize;
                            let mut tokens = Vec::with_capacity(n.min(bytes.len()));
                            for _ in 0..n {
                                let t = strings[r.index(strings.len(), "string")?];
                                tokens.push(HostToken {
                                    text: t.to_owned(),
                                    position: None,
                                });
                            }
                            InputValue::Tokens(HostTokens { text, tokens })
                        }
                        kind => return Err(malformed(&format!("unknown value kind {kind}"))),
                    };
                    self.add_value(&mut out, *field, spec, value)?;
                }
                docs.push(out);
            }
            if r.at != bytes.len() {
                return Err(malformed("trailing bytes"));
            }
            for doc in docs {
                self.writer.add_document(doc)?;
            }
            Ok(doc_count)
        }
    }

    #[cfg(test)]
    pub(super) mod encode {
        //! A test-only writer of the batch layout (the hosts have their own).
        use std::collections::HashMap;

        pub enum V<'a> {
            U(u64),
            I(i64),
            S(&'a str),
            T(&'a str, &'a [&'a str]),
        }

        pub fn batch(docs: &[Vec<(&str, V)>]) -> Vec<u8> {
            let mut strings: Vec<String> = Vec::new();
            let mut ids: HashMap<String, u64> = HashMap::new();
            let mut sid = |s: &str, strings: &mut Vec<String>| -> u64 {
                *ids.entry(s.to_owned()).or_insert_with(|| {
                    strings.push(s.to_owned());
                    strings.len() as u64 - 1
                })
            };
            let mut fields: Vec<u64> = Vec::new();
            let mut field_ids: HashMap<String, u64> = HashMap::new();
            let mut body = Vec::new();
            for doc in docs {
                varint(&mut body, doc.len() as u64);
                for (name, value) in doc {
                    let f = match field_ids.get(*name) {
                        Some(&f) => f,
                        None => {
                            let s = sid(name, &mut strings);
                            fields.push(s);
                            field_ids.insert(name.to_string(), fields.len() as u64 - 1);
                            fields.len() as u64 - 1
                        }
                    };
                    varint(&mut body, f);
                    match value {
                        V::U(v) => {
                            body.push(0);
                            varint(&mut body, *v);
                        }
                        V::I(v) => {
                            body.push(1);
                            varint(&mut body, ((*v << 1) ^ (*v >> 63)) as u64);
                        }
                        V::S(s) => {
                            body.push(3);
                            let id = sid(s, &mut strings);
                            varint(&mut body, id);
                        }
                        V::T(text, tokens) => {
                            body.push(4);
                            let id = sid(text, &mut strings);
                            varint(&mut body, id);
                            varint(&mut body, tokens.len() as u64);
                            for t in tokens.iter() {
                                let id = sid(t, &mut strings);
                                varint(&mut body, id);
                            }
                        }
                    }
                }
            }
            let mut out = b"SDB1".to_vec();
            varint(&mut out, strings.len() as u64);
            for s in &strings {
                varint(&mut out, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            varint(&mut out, fields.len() as u64);
            for f in &fields {
                varint(&mut out, *f);
            }
            varint(&mut out, docs.len() as u64);
            out.extend_from_slice(&body);
            out
        }

        fn varint(out: &mut Vec<u8>, mut v: u64) {
            while v >= 0x80 {
                out.push((v as u8) | 0x80);
                v >>= 7;
            }
            out.push(v as u8);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn varint_and_zigzag_decode() {
            let mut r = Reader {
                bytes: &[0xac, 0x02, 0x03],
                at: 0,
            };
            assert_eq!(r.varint().unwrap(), 300);
            let z = r.varint().unwrap();
            assert_eq!(((z >> 1) as i64) ^ -((z & 1) as i64), -2);
        }

        #[test]
        fn truncated_batch_is_an_error() {
            let mut r = Reader {
                bytes: &[0x80],
                at: 0,
            };
            assert!(r.varint().is_err());
        }
    }
}

fn bad<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Unsupported(message.into()))
}

/// An open documents index (a cheap handle: clones share the index).
#[derive(Clone)]
pub struct DocIndex {
    index: Index,
    schema: ResolvedSchema,
    reader: IndexReader,
    dir: PathBuf,
}

/// The tokenizers a field may name.
fn tokenizers() -> tantivy::tokenizer::TokenizerManager {
    let manager = tantivy::tokenizer::TokenizerManager::default();
    crate::register_hebrew_tokenizer(&manager);
    manager
}

fn check_tokenizers(spec: &SchemaSpec, manager: &tantivy::tokenizer::TokenizerManager) -> Result<()> {
    for f in &spec.fields {
        if let Some(name) = &f.tokenizer {
            if manager.get(name).is_none() {
                return bad(format!("field '{}': unknown tokenizer '{name}'", f.name));
            }
        }
    }
    Ok(())
}

/// A query tree. Every leaf names its field; a text value is ONE term as it
/// is in the dictionary (the host tokenizes its query itself).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DocQuery {
    All,
    Term {
        field: String,
        value: Value,
    },
    /// Any of the values.
    Terms {
        field: String,
        values: Vec<Value>,
    },
    Prefix {
        field: String,
        value: String,
    },
    /// `*` = any run, `?` = one character, `\` escapes the next character.
    Wildcard {
        field: String,
        pattern: String,
    },
    /// A regular expression over a whole term.
    Regex {
        field: String,
        pattern: String,
    },
    Fuzzy {
        field: String,
        value: String,
        distance: u8,
        /// A swap of two adjacent characters counts as one edit.
        #[serde(default)]
        transposition: bool,
        /// Matches terms that START within the distance of the value.
        #[serde(default)]
        prefix: bool,
        /// At most this many matched terms, ONE cap over the whole index (all
        /// segments together), the best by `expansion_rank` kept. None or 0 = all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_expansions: Option<usize>,
        /// The order the cap keeps terms by (and, for `relative_similarity`,
        /// which terms match at all). None = `edits`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expansion_rank: Option<ExpansionRank>,
    },
    /// An inclusive range; a missing bound is open.
    Range {
        field: String,
        #[serde(default)]
        min: Option<Value>,
        #[serde(default)]
        max: Option<Value>,
    },
    Bool {
        #[serde(default)]
        must: Vec<DocQuery>,
        #[serde(default)]
        should: Vec<DocQuery>,
        #[serde(default)]
        must_not: Vec<DocQuery>,
    },
    /// Every match of `query` scores `score`.
    Const {
        query: Box<DocQuery>,
        score: f32,
    },
    Boost {
        query: Box<DocQuery>,
        boost: f32,
    },
}

/// A term whose positions a search reads for every match.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TermRef {
    pub field: String,
    pub value: Value,
}

/// What a search returns beside the matches themselves.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MatchRequest {
    /// Fast fields to read for every match.
    #[serde(default)]
    pub fast: Vec<String>,
    /// Terms whose positions (or presence, on a field without positions) are
    /// read for every match.
    #[serde(default)]
    pub positions: Vec<TermRef>,
    /// Terms whose PRESENCE is read for every match, as one bit set per match
    /// (term `i` = bit `i % 64` of the match's word `i / 64`): cheaper than
    /// `positions` when only whether a match holds each term matters.
    #[serde(default)]
    pub presence: Vec<TermRef>,
    /// Sub-queries whose MATCH is read for every match, as one bit set per
    /// match laid out like `presence` (query `i` = bit `i % 64` of word `i / 64`):
    /// what several searches would tell apart, from one search on one view.
    #[serde(default)]
    pub flags: Vec<DocQuery>,
    #[serde(default)]
    pub scores: bool,
}

/// Values per match, flat: `counts[i]` values of match `i`, then match `i + 1`'s,
/// in `values` (one allocation for all matches, not one per match).
#[derive(Clone, Debug, PartialEq)]
pub struct Ragged<T> {
    pub counts: Vec<u32>,
    pub values: Vec<T>,
}

impl<T> Default for Ragged<T> {
    fn default() -> Self {
        Ragged { counts: Vec::new(), values: Vec::new() }
    }
}

impl<T: Clone> Ragged<T> {
    /// Appends one match's values.
    pub fn push_row(&mut self, row: impl IntoIterator<Item = T>) {
        let before = self.values.len();
        self.values.extend(row);
        self.counts.push((self.values.len() - before) as u32);
    }

    /// Every match's values, one `Vec` per match.
    pub fn rows(&self) -> Vec<Vec<T>> {
        let mut at = 0;
        self.counts
            .iter()
            .map(|&n| {
                let row = self.values[at..at + n as usize].to_vec();
                at += n as usize;
                row
            })
            .collect()
    }
}

/// The order a capped fuzzy expansion keeps its terms by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpansionRank {
    /// Fewest edits, then fewest characters, then term bytes.
    Edits,
    /// Lucene's fuzzy order: similarity `1 - edits / min(term chars, value
    /// chars)` (f32) highest first, then term bytes; a term whose similarity
    /// is not above 0 (more edits than either side's length allows) does not
    /// match, capped or not.
    RelativeSimilarity,
}

/// A fuzzy term query whose expansion is ranked and capped once over every
/// segment of the searcher it runs on, then searched as a term set.
#[derive(Clone, Debug)]
struct RankedFuzzyQuery {
    fuzzy: FuzzyTermQuery,
    field: Field,
    value: String,
    transposition: bool,
    cap: Option<usize>,
    rank: ExpansionRank,
}

impl RankedFuzzyQuery {
    /// The kept terms, best first.
    fn terms(&self, searcher: &tantivy::Searcher) -> tantivy::Result<Vec<String>> {
        let dfa = self.fuzzy.automaton()?;
        let mut found = std::collections::BTreeSet::new();
        for segment in searcher.segment_readers() {
            let inverted = segment.inverted_index(self.field)?;
            let mut stream = inverted.terms().search(&dfa).into_stream()?;
            while stream.advance() {
                if let Ok(term) = std::str::from_utf8(stream.key()) {
                    found.insert(term.to_owned());
                }
            }
        }
        let value: Vec<char> = self.value.chars().collect();
        let mut ranked: Vec<(f32, u32, String)> = Vec::with_capacity(found.len());
        for term in found {
            let chars: Vec<char> = term.chars().collect();
            let edits = osa_distance(&value, &chars, self.transposition);
            let shortest = chars.len().min(value.len());
            let similarity = if edits == 0 { 1.0 } else { 1.0f32 - edits as f32 / shortest as f32 };
            if self.rank == ExpansionRank::RelativeSimilarity && edits > 0 && similarity <= 0.0 {
                continue;
            }
            let key = match self.rank {
                ExpansionRank::Edits => edits as f32 * 1e6 + chars.len() as f32,
                ExpansionRank::RelativeSimilarity => -similarity,
            };
            ranked.push((key, edits, term));
        }
        // BTreeSet order = term bytes, kept by the stable sort for ties
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(cap) = self.cap {
            ranked.truncate(cap);
        }
        Ok(ranked.into_iter().map(|(_, _, t)| t).collect())
    }
}

impl Query for RankedFuzzyQuery {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let Some(searcher) = scoring.searcher() else {
            return Err(tantivy::TantivyError::InvalidArgument(
                "a capped or ranked fuzzy query needs a searcher".into(),
            ));
        };
        let terms = self.terms(searcher)?.iter().map(|t| Term::from_field_text(self.field, t)).collect::<Vec<_>>();
        TermSetQuery::new(terms).weight(scoring)
    }
}

/// Whether `query` holds a fuzzy node with a cap or a rank.
fn has_ranked_fuzzy(query: &DocQuery) -> bool {
    match query {
        DocQuery::Fuzzy { max_expansions, expansion_rank, .. } => max_expansions.is_some() || expansion_rank.is_some(),
        DocQuery::Bool { must, should, must_not } => must.iter().chain(should).chain(must_not).any(has_ranked_fuzzy),
        DocQuery::Const { query, .. } | DocQuery::Boost { query, .. } => has_ranked_fuzzy(query),
        _ => false,
    }
}

/// Edit distance in characters; with `transposition` a swap of two adjacent
/// characters is one edit (optimal string alignment, as the Levenshtein DFA).
fn osa_distance(a: &[char], b: &[char], transposition: bool) -> u32 {
    let w = b.len() + 1;
    let mut d = vec![0u32; (a.len() + 1) * w];
    for i in 0..=a.len() {
        d[i * w] = i as u32;
    }
    for j in 0..=b.len() {
        d[j] = j as u32;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = u32::from(a[i - 1] != b[j - 1]);
            let mut best = (d[(i - 1) * w + j] + 1).min(d[i * w + j - 1] + 1).min(d[(i - 1) * w + j - 1] + cost);
            if transposition && i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[(i - 2) * w + j - 2] + 1);
            }
            d[i * w + j] = best;
        }
    }
    d[a.len() * w + b.len()]
}

/// One fast field's values, one per match.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnValues {
    /// Each match's values: u64 as is, i64 as its two's complement bits, f64
    /// as its bits.
    Numbers(Ragged<u64>),
    /// Each match's values of a text field (as fed, whole).
    Strings(Vec<Vec<String>>),
    /// Each match's values of a bytes field.
    Bytes(Vec<Vec<Vec<u8>>>),
}

/// Every match of a search, in index order (segment, then document: the sort
/// key's order inside a segment).
#[derive(Clone, Default)]
pub struct Matches {
    /// The view of the index the search ran on; [`Matches::document`] reads from it.
    searcher: Option<tantivy::Searcher>,
    /// Each match's address, for [`Matches::document`]: segment << 32 | doc.
    pub addresses: Vec<u64>,
    /// Per requested fast field.
    pub columns: Vec<ColumnValues>,
    /// Per requested term, per match: the term's positions in the document
    /// (ascending). On a field without positions: one `0` when the document
    /// holds the term. Empty when it does not.
    pub positions: Vec<Ragged<u32>>,
    /// Per match, when asked for.
    pub scores: Vec<f32>,
    /// The `presence` terms' bit sets: [`Matches::presence_words`] u64 per
    /// match, in match order (term `i` = bit `i % 64` of word `i / 64`).
    pub presence: Vec<u64>,
    /// u64 words per match in [`Matches::presence`]: ceil(presence terms / 64).
    pub presence_words: usize,
    /// The `flags` sub-queries' bit sets: [`Matches::flag_words`] u64 per match,
    /// in match order (query `i` = bit `i % 64` of word `i / 64`).
    pub flags: Vec<u64>,
    /// u64 words per match in [`Matches::flags`]: ceil(flag queries / 64).
    pub flag_words: usize,
}

impl DocIndex {
    /// Creates a fresh index in `dir`, wiping whatever it held.
    pub fn create(dir: &Path, spec: SchemaSpec) -> Result<DocIndex> {
        let (schema, settings) = spec.build()?;
        check_tokenizers(&spec, &tokenizers())?;
        if dir.exists() {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
        } else {
            fs::create_dir_all(dir)?;
        }
        let index = Index::create(crate::index_build_memory::open(dir)?, schema, settings)?;
        spec.save(dir)?;
        Self::wrap(index, spec, dir)
    }

    /// Opens an existing index with the schema it was created with.
    pub fn open(dir: &Path) -> Result<DocIndex> {
        let Some(spec) = SchemaSpec::load(dir)? else {
            return bad("the index has no schema spec");
        };
        let index = Index::open(crate::index_build_memory::open(dir)?)?;
        Self::wrap(index, spec, dir)
    }

    fn wrap(index: Index, spec: SchemaSpec, dir: &Path) -> Result<DocIndex> {
        crate::register_hebrew_tokenizer(index.tokenizers());
        check_tokenizers(&spec, index.tokenizers())?;
        let schema = ResolvedSchema::new(spec, &index.schema())?;
        let reader = index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into()?;
        Ok(DocIndex { index, schema, reader, dir: dir.to_path_buf() })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn spec(&self) -> &SchemaSpec {
        &self.schema.spec
    }

    /// Live documents in the view searches use.
    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    /// Shows the latest commit to the searches that start after it.
    pub fn reload(&self) -> Result<()> {
        Ok(self.reader.reload()?)
    }

    /// The payload of the latest commit.
    pub fn committed_payload(&self) -> Result<Option<String>> {
        Ok(self.index.load_metas()?.payload)
    }

    pub fn writer(&self, heap_bytes: usize, num_threads: usize) -> Result<DocWriter> {
        let writer = if num_threads == 0 {
            self.index.writer(heap_bytes)?
        } else {
            self.index.writer_with_num_threads(num_threads, heap_bytes)?
        };
        Ok(DocWriter { index: self.clone(), writer })
    }

    fn term(&self, field: Field, spec: &FieldSpec, value: &Value) -> Result<Term> {
        let wrong = || Error::Unsupported(format!("field '{}': the value {value} does not fit its type", spec.name));
        Ok(match spec.field_type {
            FieldType::U64 => Term::from_field_u64(field, value.as_u64().ok_or_else(wrong)?),
            FieldType::I64 => Term::from_field_i64(field, value.as_i64().ok_or_else(wrong)?),
            FieldType::F64 => Term::from_field_f64(field, value.as_f64().ok_or_else(wrong)?),
            FieldType::Text => Term::from_field_text(field, value.as_str().ok_or_else(wrong)?),
            FieldType::Facet => {
                Term::from_facet(field, &Facet::from_text(value.as_str().ok_or_else(wrong)?).map_err(|_| wrong())?)
            }
            FieldType::Bytes => {
                let bytes = crate::util_base64::decode(value.as_str().ok_or_else(wrong)?).map_err(|_| wrong())?;
                Term::from_field_bytes(field, &bytes)
            }
        })
    }

    fn searchable(&self, name: &str) -> Result<(Field, &FieldSpec)> {
        let (field, spec) = self.schema.field(name)?;
        if !spec.indexed && spec.field_type != FieldType::Facet {
            return bad(format!("field '{name}' is not indexed"));
        }
        Ok((field, spec))
    }

    fn text(&self, name: &str) -> Result<Field> {
        let (field, spec) = self.searchable(name)?;
        if spec.field_type != FieldType::Text {
            return bad(format!("field '{name}' is not a text field"));
        }
        Ok(field)
    }

    /// The tantivy query a tree stands for.
    pub fn build_query(&self, query: &DocQuery) -> Result<Box<dyn Query>> {
        Ok(match query {
            DocQuery::All => Box::new(AllQuery),
            DocQuery::Term { field, value } => {
                let (f, spec) = self.searchable(field)?;
                Box::new(TermQuery::new(self.term(f, spec, value)?, IndexRecordOption::WithFreqs))
            }
            DocQuery::Terms { field, values } => {
                let (f, spec) = self.searchable(field)?;
                let terms = values.iter().map(|v| self.term(f, spec, v)).collect::<Result<Vec<_>>>()?;
                Box::new(TermSetQuery::new(terms))
            }
            DocQuery::Prefix { field, value } => {
                Box::new(RegexQuery::from_pattern(&format!("(?s){}.*", regex_literal(value)), self.text(field)?)?)
            }
            DocQuery::Wildcard { field, pattern } => {
                Box::new(RegexQuery::from_pattern(&wildcard_regex(pattern), self.text(field)?)?)
            }
            DocQuery::Regex { field, pattern } => Box::new(RegexQuery::from_pattern(pattern, self.text(field)?)?),
            DocQuery::Fuzzy { field, value, distance, transposition, prefix, max_expansions, expansion_rank } => {
                let f = self.text(field)?;
                let term = Term::from_field_text(f, value);
                if *distance > 2 {
                    return bad("a fuzzy distance is at most 2");
                }
                let fuzzy = if *prefix {
                    FuzzyTermQuery::new_prefix(term, *distance, *transposition)
                } else {
                    FuzzyTermQuery::new(term, *distance, *transposition)
                };
                if max_expansions.is_none() && expansion_rank.is_none() {
                    Box::new(fuzzy)
                } else {
                    if *prefix {
                        return bad("a prefix fuzzy query takes no max_expansions / expansion_rank");
                    }
                    Box::new(RankedFuzzyQuery {
                        fuzzy,
                        field: f,
                        value: value.clone(),
                        transposition: *transposition,
                        cap: max_expansions.filter(|&n| n > 0),
                        rank: expansion_rank.unwrap_or(ExpansionRank::Edits),
                    })
                }
            }
            DocQuery::Range { field, min, max } => {
                let (f, spec) = self.schema.field(field)?;
                if !spec.indexed && !spec.fast {
                    return bad(format!("field '{field}' is neither indexed nor fast"));
                }
                if min.is_none() && max.is_none() {
                    return bad("a range needs at least one bound");
                }
                let bound = |v: &Option<Value>| -> Result<Bound<Term>> {
                    Ok(match v {
                        Some(v) => Bound::Included(self.term(f, spec, v)?),
                        None => Bound::Unbounded,
                    })
                };
                Box::new(RangeQuery::new(bound(min)?, bound(max)?))
            }
            DocQuery::Bool { must, should, must_not } => {
                let mut clauses = Vec::with_capacity(must.len() + should.len() + must_not.len());
                for (occur, list) in [(Occur::Must, must), (Occur::Should, should), (Occur::MustNot, must_not)] {
                    for q in list {
                        clauses.push((occur, self.build_query(q)?));
                    }
                }
                if must.is_empty() && should.is_empty() && !must_not.is_empty() {
                    // only exclusions: everything but them
                    clauses.push((Occur::Must, Box::new(AllQuery)));
                }
                Box::new(BooleanQuery::new(clauses))
            }
            DocQuery::Const { query, score } => Box::new(ConstScoreQuery::new(self.build_query(query)?, *score)),
            DocQuery::Boost { query, boost } => Box::new(BoostQuery::new(self.build_query(query)?, *boost)),
        })
    }

    /// Every match of `query`, with what `request` asks for.
    pub fn search(&self, query: &DocQuery, request: &MatchRequest) -> Result<Matches> {
        self.search_cancellable(query, request, None)
    }

    /// As [`DocIndex::search`]; stops with [`Error::Cancelled`] soon after
    /// `cancel` is cancelled (checked per segment and every 4096 docs).
    pub fn search_cancellable(&self, query: &DocQuery, request: &MatchRequest, cancel: Option<&CancelToken>) -> Result<Matches> {
        CancelToken::check(cancel)?;
        let query = self.build_query(query)?;
        let searcher = self.reader.searcher();
        let scoring = if request.scores {
            EnableScoring::enabled_from_searcher(&searcher)
        } else {
            EnableScoring::disabled_from_searcher(&searcher)
        };
        let weight = query.weight(scoring)?;
        let fast = request.fast.iter().map(|name| self.schema.field(name).map(|(_, s)| s)).collect::<Result<Vec<_>>>()?;
        for f in &fast {
            if !f.fast {
                return bad(format!("field '{}' is not a fast field", f.name));
            }
        }
        let terms = request
            .positions
            .iter()
            .map(|t| {
                let (field, spec) = self.searchable(&t.field)?;
                Ok((self.term(field, spec, &t.value)?, spec.positions))
            })
            .collect::<Result<Vec<_>>>()?;
        let presence = request
            .presence
            .iter()
            .map(|t| {
                let (field, spec) = self.searchable(&t.field)?;
                self.term(field, spec, &t.value)
            })
            .collect::<Result<Vec<_>>>()?;
        let presence_words = presence.len().div_ceil(64);
        let flag_weights = request
            .flags
            .iter()
            .map(|q| Ok(self.build_query(q)?.weight(EnableScoring::disabled_from_searcher(&searcher))?))
            .collect::<Result<Vec<_>>>()?;
        let flag_words = flag_weights.len().div_ceil(64);
        let mut out = Matches {
            columns: fast
                .iter()
                .map(|f| match f.field_type {
                    FieldType::Text => ColumnValues::Strings(Vec::new()),
                    FieldType::Bytes => ColumnValues::Bytes(Vec::new()),
                    _ => ColumnValues::Numbers(Ragged::default()),
                })
                .collect(),
            positions: vec![Ragged::default(); terms.len()],
            searcher: Some(searcher.clone()),
            presence_words,
            flag_words,
            ..Default::default()
        };
        for (ord, segment) in searcher.segment_readers().iter().enumerate() {
            CancelToken::check(cancel)?;
            let mut docs = Vec::new();
            let mut scorer = weight.scorer(segment, 1.0)?;
            let alive = segment.alive_bitset();
            let mut doc = scorer.doc();
            let mut seen = 0u32;
            while doc != TERMINATED {
                if alive.is_none_or(|a| a.is_alive(doc)) {
                    docs.push(doc);
                    if request.scores {
                        out.scores.push(scorer.score());
                    }
                }
                seen = seen.wrapping_add(1);
                if seen % 4096 == 0 {
                    CancelToken::check(cancel)?;
                }
                doc = scorer.advance();
            }
            CancelToken::check(cancel)?;
            out.addresses.extend(docs.iter().map(|&d| (ord as u64) << 32 | d as u64));
            let columns = segment.fast_fields();
            for (f, column) in fast.iter().zip(out.columns.iter_mut()) {
                match column {
                    ColumnValues::Numbers(values) => match f.field_type {
                        FieldType::I64 => {
                            let col = columns.i64(&f.name)?;
                            for &d in &docs {
                                values.push_row(col.values_for_doc(d).map(|v| v as u64));
                            }
                        }
                        FieldType::F64 => {
                            let col = columns.f64(&f.name)?;
                            for &d in &docs {
                                values.push_row(col.values_for_doc(d).map(f64::to_bits));
                            }
                        }
                        _ => {
                            let col = columns.u64(&f.name)?;
                            for &d in &docs {
                                values.push_row(col.values_for_doc(d));
                            }
                        }
                    },
                    ColumnValues::Strings(values) => match columns.str(&f.name)? {
                        Some(col) => {
                            let ords: Vec<Vec<u64>> =
                                docs.iter().map(|&d| col.term_ords(d).collect()).collect();
                            let terms = batch_terms(&ords, |sorted, cb| {
                                col.dictionary().sorted_ords_to_term_cb(sorted, cb)
                            })?;
                            values.extend(terms.into_iter().map(|all| {
                                // as ord_to_str: a term that is not UTF-8 reads as empty
                                all.into_iter()
                                    .map(|b| String::from_utf8(b).unwrap_or_default())
                                    .collect()
                            }));
                        }
                        None => values.extend(docs.iter().map(|_| Vec::new())),
                    },
                    ColumnValues::Bytes(values) => match columns.bytes(&f.name)? {
                        Some(col) => {
                            let ords: Vec<Vec<u64>> =
                                docs.iter().map(|&d| col.term_ords(d).collect()).collect();
                            values.extend(batch_terms(&ords, |sorted, cb| {
                                col.dictionary().sorted_ords_to_term_cb(sorted, cb)
                            })?);
                        }
                        None => values.extend(docs.iter().map(|_| Vec::new())),
                    },
                }
            }
            if presence_words > 0 {
                // One doc-ordered walk of each term's postings over the segment's matches.
                let first = out.presence.len();
                out.presence.resize(first + docs.len() * presence_words, 0);
                let bits = &mut out.presence[first..];
                for (i, term) in presence.iter().enumerate() {
                    let Some(mut p) = segment.inverted_index(term.field())?.read_postings(term, IndexRecordOption::Basic)?
                    else {
                        continue;
                    };
                    let (word, bit) = (i / 64, 1u64 << (i % 64));
                    for (m, &d) in docs.iter().enumerate() {
                        if p.doc() < d {
                            p.seek(d);
                        }
                        if p.doc() == TERMINATED {
                            break;
                        }
                        if p.doc() == d {
                            bits[m * presence_words + word] |= bit;
                        }
                    }
                }
            }
            if flag_words > 0 {
                // One doc-ordered pass of each sub-query's scorer over the segment's matches.
                let first = out.flags.len();
                out.flags.resize(first + docs.len() * flag_words, 0);
                let bits = &mut out.flags[first..];
                for (i, weight) in flag_weights.iter().enumerate() {
                    let mut scorer = weight.scorer(segment, 1.0)?;
                    let (word, bit) = (i / 64, 1u64 << (i % 64));
                    for (m, &d) in docs.iter().enumerate() {
                        if scorer.doc() < d {
                            scorer.seek(d);
                        }
                        if scorer.doc() == TERMINATED {
                            break;
                        }
                        if scorer.doc() == d {
                            bits[m * flag_words + word] |= bit;
                        }
                    }
                }
            }
            CancelToken::check(cancel)?;
            for ((term, with_positions), per_match) in terms.iter().zip(out.positions.iter_mut()) {
                CancelToken::check(cancel)?;
                let record = if *with_positions { IndexRecordOption::WithFreqsAndPositions } else { IndexRecordOption::Basic };
                let mut postings = segment.inverted_index(term.field())?.read_postings(term, record)?;
                let mut found = Vec::new();
                for &d in &docs {
                    found.clear();
                    if let Some(p) = postings.as_mut() {
                        if p.doc() < d {
                            p.seek(d);
                        }
                        if p.doc() == d {
                            if *with_positions {
                                p.positions(&mut found);
                            } else {
                                found.push(0);
                            }
                        }
                    }
                    per_match.push_row(found.iter().copied());
                }
            }
        }
        Ok(out)
    }

    /// The stored fields of the document at `address` (one of `matches`'
    /// addresses; read from the view that search ran on), as `{field: [values]}`.
    pub fn document(&self, matches: &Matches, address: u64) -> Result<Value> {
        let Some(searcher) = &matches.searcher else {
            return bad("no such document");
        };
        let address = DocAddress::new((address >> 32) as u32, address as u32);
        if address.segment_ord as usize >= searcher.segment_readers().len() {
            return bad("no such document");
        }
        let doc: TantivyDocument = searcher.doc(address)?;
        let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for (field, value) in doc.field_values() {
            let name = self.index.schema().get_field_name(field).to_string();
            let value = match OwnedValue::from(value) {
                OwnedValue::Str(s) => Value::from(s),
                OwnedValue::PreTokStr(p) => Value::from(p.text),
                OwnedValue::U64(n) => Value::from(n),
                OwnedValue::I64(n) => Value::from(n),
                OwnedValue::F64(n) => Value::from(n),
                OwnedValue::Facet(f) => Value::from(f.to_path_string()),
                OwnedValue::Bytes(b) => Value::from(crate::util_base64::encode(&b)),
                _ => Value::Null,
            };
            out.entry(name).or_default().push(value);
        }
        Ok(serde_json::to_value(out).expect("a document serializes"))
    }

    /// The text field's terms that start with `prefix`, in dictionary order,
    /// each with the number of documents holding it (summed over segments;
    /// deleted documents still count until a merge). `limit` 0 = all.
    pub fn terms(&self, field: &str, prefix: &str, limit: usize) -> Result<Vec<(String, u64)>> {
        let field = self.text(field)?;
        let searcher = self.reader.searcher();
        let mut all: BTreeMap<Vec<u8>, u64> = BTreeMap::new();
        for segment in searcher.segment_readers() {
            let index = segment.inverted_index(field)?;
            let mut stream = index.terms().range().ge(prefix.as_bytes()).into_stream()?;
            while stream.advance() {
                if !stream.key().starts_with(prefix.as_bytes()) {
                    break;
                }
                *all.entry(stream.key().to_vec()).or_default() += u64::from(stream.value().doc_freq);
                // one segment's own first `limit` terms are enough for the merged first `limit`
                if limit != 0 && all.len() > limit && searcher.segment_readers().len() == 1 {
                    break;
                }
            }
        }
        let take = if limit == 0 { usize::MAX } else { limit };
        Ok(all.into_iter().take(take).map(|(k, n)| (String::from_utf8_lossy(&k).into_owned(), n)).collect())
    }
}

/// Each match's terms of a dictionary-encoded column, from its term ordinals:
/// the segment's distinct ordinals are decoded in ONE ordered pass over the
/// dictionary (a lookup per ordinal re-reads a dictionary block each time), then
/// handed back per match in the match's own order.
fn batch_terms(
    per_match: &[Vec<u64>],
    decode_sorted: impl FnOnce(&[u64], &mut dyn FnMut(&[u8])) -> std::io::Result<bool>,
) -> Result<Vec<Vec<Vec<u8>>>> {
    let mut sorted: Vec<u64> = per_match.iter().flatten().copied().collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut terms: Vec<Vec<u8>> = Vec::with_capacity(sorted.len());
    let all_found = decode_sorted(&sorted, &mut |term| terms.push(term.to_vec()))?;
    if !all_found || terms.len() != sorted.len() {
        return bad("a column's term ordinal is missing from its dictionary");
    }
    Ok(per_match
        .iter()
        .map(|ords| {
            ords.iter()
                .map(|ord| {
                    terms[sorted
                        .binary_search(ord)
                        .expect("every ordinal was decoded")]
                    .clone()
                })
                .collect()
        })
        .collect())
}

/// A literal as a regular expression: every character that is not a letter
/// or digit goes into a one-character class, so no escape sequence is formed.
fn regex_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else {
            out.push('[');
            if matches!(c, '\\' | ']' | '^' | '-' | '[') {
                out.push('\\');
            }
            out.push(c);
            out.push(']');
        }
    }
    out
}

/// A `*` / `?` pattern as a regular expression (`(?s)`: both cross a newline).
fn wildcard_regex(pattern: &str) -> String {
    let mut out = String::from("(?s)");
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '\\' => out.push_str(&regex_literal(&chars.next().unwrap_or('\\').to_string())),
            c => out.push_str(&regex_literal(&c.to_string())),
        }
    }
    out
}

/// The one writer of a [`DocIndex`].
pub struct DocWriter {
    index: DocIndex,
    writer: IndexWriter,
}

/// A text value the host tokenized itself.
#[derive(Debug, Deserialize)]
pub struct HostTokens {
    #[serde(default)]
    text: String,
    tokens: Vec<HostToken>,
}

#[derive(Debug, Deserialize)]
struct HostToken {
    text: String,
    /// The word position; default = the token's index.
    #[serde(default)]
    position: Option<usize>,
}

/// One field value of a document to add, decoded straight from the wire (no
/// value tree in between): a number, a string, or host tokens.
#[derive(Debug)]
pub enum InputValue {
    U64(u64),
    I64(i64),
    F64(f64),
    Str(String),
    Tokens(HostTokens),
}

impl InputValue {
    fn as_u64(&self) -> Option<u64> {
        match *self {
            InputValue::U64(v) => Some(v),
            InputValue::I64(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match *self {
            InputValue::U64(v) => i64::try_from(v).ok(),
            InputValue::I64(v) => Some(v),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match *self {
            InputValue::U64(v) => Some(v as f64),
            InputValue::I64(v) => Some(v as f64),
            InputValue::F64(v) => Some(v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            InputValue::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// A document to add: `{field: value | [values]}`, in the order given.
#[derive(Debug, Default)]
pub struct InputDoc(pub Vec<(String, Vec<InputValue>)>);

struct InputValueVisitor;

impl<'de> serde::de::Visitor<'de> for InputValueVisitor {
    type Value = InputValue;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a number, a string or {\"text\", \"tokens\"}")
    }
    fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<InputValue, E> {
        Ok(InputValue::U64(v))
    }
    fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<InputValue, E> {
        Ok(if v >= 0 { InputValue::U64(v as u64) } else { InputValue::I64(v) })
    }
    fn visit_f64<E: serde::de::Error>(self, v: f64) -> std::result::Result<InputValue, E> {
        Ok(InputValue::F64(v))
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<InputValue, E> {
        Ok(InputValue::Str(v.to_owned()))
    }
    fn visit_string<E: serde::de::Error>(self, v: String) -> std::result::Result<InputValue, E> {
        Ok(InputValue::Str(v))
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> std::result::Result<InputValue, A::Error> {
        HostTokens::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(InputValue::Tokens)
    }
}

impl<'de> Deserialize<'de> for InputValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(InputValueVisitor)
    }
}

/// One value or an array of them.
struct InputValues(Vec<InputValue>);

impl<'de> Deserialize<'de> for InputValues {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = InputValues;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a field value or an array of them")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<InputValues, E> {
                InputValueVisitor.visit_u64(v).map(|v| InputValues(vec![v]))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<InputValues, E> {
                InputValueVisitor.visit_i64(v).map(|v| InputValues(vec![v]))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> std::result::Result<InputValues, E> {
                InputValueVisitor.visit_f64(v).map(|v| InputValues(vec![v]))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<InputValues, E> {
                InputValueVisitor.visit_str(v).map(|v| InputValues(vec![v]))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> std::result::Result<InputValues, E> {
                InputValueVisitor.visit_string(v).map(|v| InputValues(vec![v]))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> std::result::Result<InputValues, A::Error> {
                InputValueVisitor.visit_map(map).map(|v| InputValues(vec![v]))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<InputValues, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(v) = seq.next_element::<InputValue>()? {
                    out.push(v);
                }
                Ok(InputValues(out))
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for InputDoc {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = InputDoc;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a document: an object of field values")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<InputDoc, A::Error> {
                let mut out = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((name, values)) = map.next_entry::<String, InputValues>()? {
                    // a repeated field: the last one wins (as a JSON object)
                    out.retain(|(n, _): &(String, Vec<InputValue>)| *n != name);
                    out.push((name, values.0));
                }
                Ok(InputDoc(out))
            }
        }
        d.deserialize_map(V)
    }
}

impl DocWriter {
    /// Adds a document given as `{field: value}` or `{field: [values]}`.
    /// Text: a string (tokenized by the field's tokenizer) or
    /// `{"text": ..., "tokens": [{"text": ..., "position": n}]}` (tokenized by
    /// the host). Bytes: base64. Facet: `/a/b`.
    pub fn add(&mut self, doc: &Value) -> Result<()> {
        let doc = InputDoc::deserialize(doc)
            .map_err(|e| Error::Unsupported(format!("a document is an object of field values: {e}")))?;
        self.add_input(doc)
    }

    /// As [`DocWriter::add`], the document already decoded (e.g. straight from
    /// the wire as a `Vec<InputDoc>`).
    pub fn add_input(&mut self, doc: InputDoc) -> Result<()> {
        let mut out = TantivyDocument::default();
        for (name, values) in doc.0 {
            let (field, spec) = self.index.schema.field(&name)?;
            for v in values {
                self.add_value(&mut out, field, spec, v)?;
            }
        }
        self.writer.add_document(out)?;
        Ok(())
    }

    fn add_value(&self, out: &mut TantivyDocument, field: Field, spec: &FieldSpec, v: InputValue) -> Result<()> {
        let wrong = || Error::Unsupported(format!("field '{}': the value {v:?} does not fit its type", spec.name));
        match spec.field_type {
            FieldType::U64 => out.add_u64(field, v.as_u64().ok_or_else(wrong)?),
            FieldType::I64 => out.add_i64(field, v.as_i64().ok_or_else(wrong)?),
            FieldType::F64 => out.add_f64(field, v.as_f64().ok_or_else(wrong)?),
            FieldType::Facet => out.add_facet(field, Facet::from_text(v.as_str().ok_or_else(wrong)?).map_err(|_| wrong())?),
            FieldType::Bytes => {
                out.add_bytes(field, &crate::util_base64::decode(v.as_str().ok_or_else(wrong)?).map_err(|_| wrong())?)
            }
            FieldType::Text => match v {
                InputValue::Str(s) => out.add_text(field, s),
                InputValue::Tokens(host) => {
                    if spec.fast {
                        return bad(format!("field '{}': a fast text field takes plain strings only", spec.name));
                    }
                    let mut tokens: Vec<Token> = host
                        .tokens
                        .into_iter()
                        .enumerate()
                        .map(|(i, t)| Token { position: t.position.unwrap_or(i), text: t.text, ..Default::default() })
                        .collect();
                    // the postings writer needs ascending positions
                    tokens.sort_by_key(|t| t.position);
                    out.add_pre_tokenized_text(field, PreTokenizedString { text: host.text, tokens });
                }
                _ => return Err(wrong()),
            },
        }
        Ok(())
    }

    /// Deletes every document matching `query` (as of this call). A `fuzzy`
    /// node with `max_expansions` / `expansion_rank` is refused: its terms
    /// depend on a searcher's view, which a delete does not have.
    pub fn delete(&mut self, query: &DocQuery) -> Result<()> {
        if has_ranked_fuzzy(query) {
            return bad("a delete query takes no fuzzy max_expansions / expansion_rank");
        }
        self.writer.delete_query(self.index.build_query(query)?)?;
        Ok(())
    }

    pub fn delete_all(&mut self) -> Result<()> {
        self.writer.delete_all_documents()?;
        Ok(())
    }

    /// Commits, with an optional payload stored atomically with the commit,
    /// and shows the commit to new searches.
    pub fn commit(&mut self, payload: Option<&str>) -> Result<()> {
        let mut prepared = self.writer.prepare_commit()?;
        if let Some(p) = payload {
            prepared.set_payload(p);
        }
        prepared.commit()?;
        self.index.reload()
    }

    pub fn rollback(&mut self) -> Result<()> {
        self.writer.rollback()?;
        Ok(())
    }

    /// Merges every segment into one (purging deleted documents).
    pub fn merge_all(&mut self) -> Result<()> {
        // no background merge may take a segment away between the listing and the merge
        self.writer.set_merge_policy(Box::new(tantivy::merge_policy::NoMergePolicy));
        for attempt in 0.. {
            let ids = self.index.index.searchable_segment_ids()?;
            let deletes = self.index.index.searchable_segment_metas()?.iter().any(|m| m.has_deletes());
            if ids.len() <= 1 && !deletes {
                break;
            }
            match self.writer.merge(&ids).wait() {
                Ok(_) => break,
                // a merge already running won the segments: list again
                Err(_) if attempt < 5 => std::thread::sleep(std::time::Duration::from_millis(50)),
                Err(e) => return Err(e.into()),
            }
        }
        self.index.reload()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SPEC: &str = r#"{"fields":[
        {"name":"id","type":"u64","indexed":true,"fast":true},
        {"name":"ord","type":"u64","fast":true},
        {"name":"delta","type":"i64","fast":true,"stored":true},
        {"name":"path","type":"text","indexed":true,"fast":true,"stored":true},
        {"name":"tags","type":"text","indexed":true},
        {"name":"seq","type":"text","indexed":true,"positions":true,"tokenizer":"whitespace"},
        {"name":"host","type":"text","indexed":true,"positions":true},
        {"name":"where","type":"facet"}],
        "roles":{"key":"id","sort":"ord"}}"#;

    fn index() -> (tempfile::TempDir, DocIndex) {
        let dir = tempfile::tempdir().unwrap();
        let index = DocIndex::create(dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
        {
            let mut w = index.writer(20_000_000, 1).unwrap();
            // fed out of sort order on purpose
            w.add(&json!({"id":3,"ord":30,"delta":-5,"path":"c:\\books\\gamma.pdf","tags":["red","blue"],
                "seq":"one two one","where":"/lib/a",
                "host":{"text":"x","tokens":[{"text":"k1"},{"text":"k2","position":5}]}}))
                .unwrap();
            w.add(&json!({"id":1,"ord":10,"path":"c:\\books\\alpha.txt","tags":"red","seq":"two three","where":"/lib/b"}))
                .unwrap();
            w.add(&json!({"id":2,"ord":20,"delta":7,"path":"d:\\x\\beta.txt","tags":"green","seq":"three","where":"/other"}))
                .unwrap();
            w.commit(Some("stamp-1")).unwrap();
        }
        (dir, index)
    }

    /// A capped / ranked fuzzy query keeps Lucene's best terms over every
    /// segment together, and `relative_similarity` drops terms of similarity <= 0.
    #[test]
    fn ranked_fuzzy_caps_once_over_all_segments() {
        let dir = tempfile::tempdir().unwrap();
        let index = DocIndex::create(dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
        let tags = ["abc", "abd", "abcd", "abce", "xbc", "ab", "a", "bac", "zzzz"];
        {
            let mut w = index.writer(20_000_000, 1).unwrap();
            for (i, tag) in tags.iter().enumerate() {
                w.add(&json!({"id": i as u64 + 1, "ord": i as u64, "tags": tag})).unwrap();
                w.commit(None).unwrap(); // one segment per document
            }
        }
        index.reload().unwrap();
        assert!(index.reader.searcher().segment_readers().len() > 1);
        let fuzzy = |extra: serde_json::Value| {
            let mut q = json!({"type":"fuzzy","field":"tags","value":"abc","distance":2,"transposition":true});
            q.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let mut got = ids(&index, q);
            got.sort();
            got
        };
        // plain: every term within 2 edits ("a" too)
        assert_eq!(fuzzy(json!({})), [1, 2, 3, 4, 5, 6, 7, 8]);
        // Lucene's filter alone: "a" (2 edits, 1 char) has similarity < 0
        assert_eq!(fuzzy(json!({"expansion_rank":"relative_similarity"})), [1, 2, 3, 4, 5, 6, 8]);
        // 0 = uncapped
        assert_eq!(fuzzy(json!({"expansion_rank":"relative_similarity","max_expansions":0})), [1, 2, 3, 4, 5, 6, 8]);
        // a delete cannot rank (no searcher view): refused up front
        let ranked: DocQuery = serde_json::from_value(json!({"type":"bool","should":[{"type":"fuzzy","field":"tags",
            "value":"abc","distance":1,"max_expansions":3}]})).unwrap();
        assert!(index.writer(20_000_000, 1).unwrap().delete(&ranked).is_err());
        // a repeated field in a raw document: the last one wins
        let doc: InputDoc = rmp_like_repeated();
        assert_eq!(doc.0.len(), 1);
        assert!(matches!(doc.0[0].1[..], [InputValue::U64(2)]));
        // cap 3: "abc" (1.0), then the 0.667 ties by bytes: "abcd", "abce"
        assert_eq!(fuzzy(json!({"expansion_rank":"relative_similarity","max_expansions":3})), [1, 3, 4]);
        // edits order: "abc", then 1 edit shortest first ("ab"), then by bytes ("abd" < "bac" < "xbc")
        assert_eq!(fuzzy(json!({"max_expansions":3})), [1, 2, 6]);
        assert!(index
            .build_query(&serde_json::from_value(json!({"type":"fuzzy","field":"tags","value":"abc","distance":1,
                "prefix":true,"max_expansions":3})).unwrap())
            .is_err());
    }

    /// `{"id": 1, "id": 2}` as raw JSON text (a Value would already dedupe).
    fn rmp_like_repeated() -> InputDoc {
        serde_json::from_str(r#"{"id": 1, "id": 2}"#).unwrap()
    }

    #[test]
    fn a_cancelled_search_stops() {
        let (_dir, index) = index();
        let token = CancelToken::new();
        let all = DocQuery::All;
        assert_eq!(index.search_cancellable(&all, &MatchRequest::default(), Some(&token)).unwrap().addresses.len(), 3);
        token.cancel();
        assert!(matches!(index.search_cancellable(&all, &MatchRequest::default(), Some(&token)), Err(Error::Cancelled)));
    }

    fn numbers(m: &Matches, column: usize) -> Vec<Vec<u64>> {
        match &m.columns[column] {
            ColumnValues::Numbers(values) => values.rows(),
            other => panic!("{other:?}"),
        }
    }

    fn ids(index: &DocIndex, query: serde_json::Value) -> Vec<u64> {
        let query: DocQuery = serde_json::from_value(query).unwrap();
        let request = MatchRequest { fast: vec!["id".into()], ..Default::default() };
        match &index.search(&query, &request).unwrap().columns[0] {
            ColumnValues::Numbers(values) => values.rows().iter().map(|v| v[0]).collect(),
            other => panic!("{other:?}"),
        }
    }

    /// The same documents added as a compact batch and as wire documents index alike.
    #[test]
    fn batch_and_wire_documents_index_alike() {
        use batch::encode::{batch, V};
        let wire_dir = tempfile::tempdir().unwrap();
        let wire = DocIndex::create(wire_dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
        {
            let mut w = wire.writer(20_000_000, 1).unwrap();
            w.add(&json!({"id":3,"ord":30,"delta":-5,"path":"c:\\books\\gamma.pdf","tags":["red","blue"],
                "seq":"one two one","where":"/lib/a","host":{"text":"x","tokens":[{"text":"k1"},{"text":"k2"},{"text":"k1"}]}}))
                .unwrap();
            w.add(&json!({"id":1,"ord":10,"path":"c:\\books\\alpha.txt","tags":"red","seq":"two three","where":"/lib/b"}))
                .unwrap();
            w.commit(None).unwrap();
        }
        let batch_dir = tempfile::tempdir().unwrap();
        let batched = DocIndex::create(batch_dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
        {
            let mut w = batched.writer(20_000_000, 1).unwrap();
            let bytes = batch(&[
                vec![
                    ("id", V::U(3)),
                    ("ord", V::U(30)),
                    ("delta", V::I(-5)),
                    ("path", V::S("c:\\books\\gamma.pdf")),
                    ("tags", V::S("red")),
                    ("tags", V::S("blue")),
                    ("seq", V::S("one two one")),
                    ("where", V::S("/lib/a")),
                    ("host", V::T("x", &["k1", "k2", "k1"])),
                ],
                vec![
                    ("id", V::U(1)),
                    ("ord", V::U(10)),
                    ("path", V::S("c:\\books\\alpha.txt")),
                    ("tags", V::S("red")),
                    ("seq", V::S("two three")),
                    ("where", V::S("/lib/b")),
                ],
            ]);
            assert_eq!(w.add_batch(&bytes).unwrap(), 2);
            w.commit(None).unwrap();
            // a damaged batch is refused and adds nothing (decoded whole before any add)
            assert!(w.add_batch(&bytes[..bytes.len() - 1]).is_err());
            assert!(w.add_batch(b"XXXX").is_err());
            w.commit(None).unwrap();
        }
        assert_eq!(wire.num_docs(), batched.num_docs());
        for q in [
            json!({"type":"all"}),
            json!({"type":"term","field":"tags","value":"blue"}),
            json!({"type":"term","field":"tags","value":"red"}),
            json!({"type":"term","field":"where","value":"/lib"}),
            json!({"type":"range","field":"delta","max":0}),
            json!({"type":"prefix","field":"path","value":"c:\\books\\g"}),
            json!({"type":"term","field":"seq","value":"one"}),
            json!({"type":"term","field":"host","value":"k2"}),
        ] {
            assert_eq!(ids(&wire, q.clone()), ids(&batched, q.clone()), "{q}");
        }
    }

    #[test]
    fn every_query_kind_matches_in_sort_order() {
        let (_dir, index) = index();
        assert_eq!(index.num_docs(), 3);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("stamp-1"));
        assert_eq!(ids(&index, json!({"type":"all"})), [1, 2, 3]);
        assert_eq!(ids(&index, json!({"type":"term","field":"tags","value":"red"})), [1, 3]);
        assert_eq!(ids(&index, json!({"type":"term","field":"id","value":2})), [2]);
        assert_eq!(ids(&index, json!({"type":"terms","field":"tags","values":["green","blue"]})), [2, 3]);
        assert_eq!(ids(&index, json!({"type":"prefix","field":"path","value":"c:\\books\\"})), [1, 3]);
        assert_eq!(ids(&index, json!({"type":"wildcard","field":"path","pattern":"*.txt"})), [1, 2]);
        assert_eq!(ids(&index, json!({"type":"wildcard","field":"path","pattern":"?:\\\\books\\\\*a.*"})), [1, 3]);
        assert_eq!(ids(&index, json!({"type":"regex","field":"path","pattern":".*(alpha|beta).*"})), [1, 2]);
        assert_eq!(ids(&index, json!({"type":"fuzzy","field":"tags","value":"gren","distance":1})), [2]);
        assert_eq!(ids(&index, json!({"type":"range","field":"ord","min":15})), [2, 3]);
        assert_eq!(ids(&index, json!({"type":"range","field":"ord","min":10,"max":20})), [1, 2]);
        assert_eq!(ids(&index, json!({"type":"term","field":"where","value":"/lib"})), [1, 3]);
        assert_eq!(ids(&index, json!({"type":"term","field":"host","value":"k2"})), [3]);
        assert_eq!(
            ids(
                &index,
                json!({"type":"bool","must":[{"type":"term","field":"tags","value":"red"}],
                    "must_not":[{"type":"term","field":"seq","value":"three"}]})
            ),
            [3]
        );
        assert_eq!(ids(&index, json!({"type":"bool","must_not":[{"type":"term","field":"id","value":1}]})), [2, 3]);
        assert_eq!(
            ids(
                &index,
                json!({"type":"bool","should":[{"type":"term","field":"id","value":1},{"type":"term","field":"id","value":3}]})
            ),
            [1, 3]
        );
    }

    #[test]
    fn matches_carry_columns_positions_scores_and_stored_fields() {
        let (_dir, index) = index();
        let query: DocQuery = serde_json::from_value(json!({"type":"bool","should":[
            {"type":"const","score":2.0,"query":{"type":"term","field":"seq","value":"one"}},
            {"type":"const","score":0.5,"query":{"type":"all"}}]}))
        .unwrap();
        let request: MatchRequest = serde_json::from_value(json!({
            "fast":["id","delta","path"],
            "positions":[{"field":"seq","value":"one"},{"field":"host","value":"k2"},{"field":"tags","value":"red"}],
            "scores":true}))
        .unwrap();
        let m = index.search(&query, &request).unwrap();
        assert_eq!(m.addresses.len(), 3);
        assert_eq!(numbers(&m, 0), [vec![1], vec![2], vec![3]]);
        assert_eq!(numbers(&m, 1), [vec![], vec![7], vec![(-5i64) as u64]]);
        assert_eq!(
            m.columns[2],
            ColumnValues::Strings(vec![
                vec!["c:\\books\\alpha.txt".into()],
                vec!["d:\\x\\beta.txt".into()],
                vec!["c:\\books\\gamma.pdf".into()]
            ])
        );
        assert_eq!(m.positions[0].rows(), [vec![], vec![], vec![0, 2]]);
        assert_eq!(m.positions[1].rows(), [vec![], vec![], vec![5]]);
        assert_eq!(m.positions[2].rows(), [vec![0], vec![], vec![0]]);
        assert_eq!(m.scores, [0.5, 0.5, 2.5]);
        let doc = index.document(&m, m.addresses[2]).unwrap();
        assert_eq!(doc, json!({"delta":[-5],"path":["c:\\books\\gamma.pdf"]}));
    }

    #[test]
    fn terms_are_listed_by_prefix_with_their_document_counts() {
        let (_dir, index) = index();
        assert_eq!(index.terms("seq", "t", 0).unwrap(), [("three".to_string(), 2), ("two".to_string(), 2)]);
        assert_eq!(index.terms("seq", "", 1).unwrap(), [("one".to_string(), 1)]);
        assert!(index.terms("ord", "", 0).is_err());
    }

    #[test]
    fn delete_by_query_and_reopen() {
        let (dir, index) = index();
        {
            let mut w = index.writer(20_000_000, 1).unwrap();
            w.delete(&serde_json::from_value(json!({"type":"prefix","field":"path","value":"c:"})).unwrap()).unwrap();
            w.add(&json!({"id":9,"ord":5,"path":"e:\\new","tags":"red"})).unwrap();
            w.commit(None).unwrap();
        }
        assert_eq!(ids(&index, json!({"type":"all"})).iter().copied().collect::<std::collections::BTreeSet<_>>(), [2, 9].into());
        drop(index);
        let index = DocIndex::open(dir.path()).unwrap();
        assert_eq!(index.num_docs(), 2);
        {
            let mut w = index.writer(20_000_000, 1).unwrap();
            w.delete_all().unwrap();
            w.commit(None).unwrap();
        }
        assert_eq!(index.num_docs(), 0);
    }

    #[test]
    fn wrong_requests_are_refused() {
        let (_dir, index) = index();
        let q = |v: serde_json::Value| index.build_query(&serde_json::from_value(v).unwrap()).map(|_| ());
        assert!(q(json!({"type":"term","field":"nope","value":1})).is_err());
        assert!(q(json!({"type":"term","field":"ord","value":1})).is_err());
        assert!(q(json!({"type":"term","field":"id","value":"x"})).is_err());
        assert!(q(json!({"type":"prefix","field":"id","value":"1"})).is_err());
        assert!(q(json!({"type":"fuzzy","field":"tags","value":"a","distance":3})).is_err());
        assert!(q(json!({"type":"range","field":"ord"})).is_err());
        let mut w = index.writer(20_000_000, 1).unwrap();
        assert!(w.add(&json!({"id":"x"})).is_err());
        assert!(w.add(&json!({"nope":1})).is_err());
        assert!(w.add(&json!([1])).is_err());
    }

    /// Flag bits equal running each sub-query as its own search, past 64 queries,
    /// on several segments, with deleted documents skipped.
    #[test]
    fn flag_bits_equal_separate_searches() {
        let dir = tempfile::tempdir().unwrap();
        let spec = r#"{"fields":[{"name":"n","type":"u64","indexed":true,"fast":true},
            {"name":"w","type":"text","indexed":true}]}"#;
        let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
        let mut w = index.writer(20_000_000, 1).unwrap();
        for seg in 0..3u64 {
            for i in 0..120u64 {
                let n = seg * 1000 + i;
                let words: Vec<String> = (0..12u64).filter(|t| (n + t) % (t + 2) == 0).map(|t| format!("t{t}x")).collect();
                w.add(&json!({"n":n,"w":words})).unwrap();
            }
            w.commit(None).unwrap();
        }
        w.delete(&serde_json::from_value(json!({"type":"term","field":"n","value":2005})).unwrap()).unwrap();
        w.commit(None).unwrap();
        drop(w);
        index.reload().unwrap();
        let mut flags: Vec<serde_json::Value> = Vec::new();
        for t in 0..12 {
            flags.push(json!({"type":"term","field":"w","value":format!("t{t}x")}));
            flags.push(json!({"type":"wildcard","field":"w","pattern":format!("*{t}x")}));
            flags.push(json!({"type":"bool","must":[{"type":"term","field":"w","value":format!("t{t}x")}],
                "must_not":[{"type":"term","field":"w","value":"t1x"}]}));
            flags.push(json!({"type":"range","field":"n","min":t * 100,"max":t * 100 + 1500}));
            flags.push(json!({"type":"prefix","field":"w","value":format!("t{}", t % 3)}));
            flags.push(json!({"type":"bool","should":[{"type":"term","field":"w","value":"t2x"},
                {"type":"term","field":"w","value":format!("t{t}x")}]}));
        }
        assert_eq!(flags.len(), 72);
        let main: DocQuery = serde_json::from_value(json!({"type":"range","field":"n","min":50,"max":2100})).unwrap();
        let request: MatchRequest = serde_json::from_value(json!({"flags": flags})).unwrap();
        let m = index.search(&main, &request).unwrap();
        assert_eq!(m.flag_words, 2);
        assert_eq!(m.flags.len(), m.addresses.len() * 2);
        for (f, q) in flags.iter().enumerate() {
            let alone = index.search(&serde_json::from_value(q.clone()).unwrap(), &MatchRequest::default()).unwrap();
            let set: std::collections::HashSet<u64> = alone.addresses.into_iter().collect();
            for (i, a) in m.addresses.iter().enumerate() {
                let bit = m.flags[i * 2 + f / 64] >> (f % 64) & 1 == 1;
                assert_eq!(bit, set.contains(a), "match {i} flag {f}");
            }
        }
        let none = index.search(&main, &MatchRequest::default()).unwrap();
        assert_eq!((none.flag_words, none.flags.len()), (0, 0));
    }

    /// Presence bits equal the positions' "holds the term" answer, past 64 terms,
    /// on several segments, with deleted documents skipped.
    #[test]
    fn presence_bits_equal_positions() {
        let dir = tempfile::tempdir().unwrap();
        let spec = r#"{"fields":[{"name":"n","type":"u64","indexed":true,"fast":true},
            {"name":"w","type":"text","indexed":true},
            {"name":"p","type":"text","indexed":true,"positions":true,"tokenizer":"whitespace"}]}"#;
        let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
        let mut w = index.writer(20_000_000, 1).unwrap();
        for seg in 0..3u64 {
            for i in 0..150u64 {
                let n = seg * 1000 + i;
                let words: Vec<String> = (0..70u64).filter(|t| (n + t) % (t % 5 + 2) == 0).map(|t| format!("t{t}")).collect();
                w.add(&json!({"n":n,"w":words,"p":words.join(" ")})).unwrap();
            }
            w.commit(None).unwrap();
        }
        w.delete(&serde_json::from_value(json!({"type":"term","field":"n","value":1003})).unwrap()).unwrap();
        w.commit(None).unwrap();
        drop(w);
        index.reload().unwrap();
        let terms: Vec<serde_json::Value> = (0..70)
            .map(|t| json!({"field": if t % 2 == 0 { "w" } else { "p" }, "value": format!("t{t}")}))
            .chain([json!({"field":"w","value":"absent"})])
            .collect();
        let request: MatchRequest = serde_json::from_value(json!({"positions": terms, "presence": terms})).unwrap();
        let m = index.search(&DocQuery::All, &request).unwrap();
        assert_eq!(m.addresses.len(), 449);
        assert_eq!(m.presence_words, 2);
        assert_eq!(m.presence.len(), 449 * 2);
        for i in 0..m.addresses.len() {
            for (t, per_match) in m.positions.iter().enumerate() {
                let bit = m.presence[i * 2 + t / 64] >> (t % 64) & 1 == 1;
                assert_eq!(bit, per_match.counts[i] > 0, "match {i} term {t}");
            }
        }
        // none asked: nothing returned
        let none = index.search(&DocQuery::All, &MatchRequest::default()).unwrap();
        assert_eq!((none.presence_words, none.presence.len()), (0, 0));
    }

    /// The batched dictionary decode of text and bytes columns gives what a lookup
    /// per ordinal gives, on several segments, with many values per document and
    /// values shared between documents and segments.
    #[test]
    fn text_and_bytes_columns_equal_lookups_per_ordinal() {
        let dir = tempfile::tempdir().unwrap();
        let spec = r#"{"fields":[{"name":"n","type":"u64","indexed":true,"fast":true},
            {"name":"k","type":"text","indexed":true,"fast":true},
            {"name":"b","type":"bytes","fast":true}]}"#;
        let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
        let mut w = index.writer(20_000_000, 1).unwrap();
        let b64 = |s: &str| crate::util_base64::encode(s.as_bytes());
        for seg in 0..3u64 {
            for i in 0..400u64 {
                let n = seg * 1000 + i;
                let mut k = vec![format!("c:\\shared\\{}", i % 7), format!("own {n}")];
                if i % 3 == 0 {
                    k.push(format!("c:\\shared\\{}", (i + 1) % 7));
                }
                let doc = if i % 11 == 0 {
                    json!({"n":n}) // no column values at all
                } else {
                    json!({"n":n,"k":k,"b":[b64(&format!("x{}", i % 5)), b64(&format!("y{n}"))]})
                };
                w.add(&doc).unwrap();
            }
            w.commit(None).unwrap(); // one segment per round
        }
        drop(w);
        index.reload().unwrap();
        let searcher = index.reader.searcher();
        assert_eq!(searcher.segment_readers().len(), 3);
        let request: MatchRequest = serde_json::from_value(json!({"fast":["k","b"]})).unwrap();
        let matches = index.search(&DocQuery::All, &request).unwrap();
        let (ColumnValues::Strings(strings), ColumnValues::Bytes(bytes)) =
            (&matches.columns[0], &matches.columns[1])
        else {
            panic!("column kinds");
        };
        assert_eq!(strings.len(), 1200);
        for (i, &address) in matches.addresses.iter().enumerate() {
            let segment = &searcher.segment_readers()[(address >> 32) as usize];
            let doc = address as u32;
            let str_col = segment.fast_fields().str("k").unwrap().unwrap();
            let want: Vec<String> = str_col
                .term_ords(doc)
                .map(|o| {
                    let mut s = String::new();
                    str_col.ord_to_str(o, &mut s).unwrap();
                    s
                })
                .collect();
            assert_eq!(strings[i], want, "text column, match {i}");
            let bytes_col = segment.fast_fields().bytes("b").unwrap().unwrap();
            let want: Vec<Vec<u8>> = bytes_col
                .term_ords(doc)
                .map(|o| {
                    let mut b = Vec::new();
                    bytes_col.ord_to_bytes(o, &mut b).unwrap();
                    b
                })
                .collect();
            assert_eq!(bytes[i], want, "bytes column, match {i}");
        }
        assert!(strings.iter().any(|v| v.len() == 3) && strings.iter().any(|v| v.is_empty()));
    }

    #[test]
    fn odd_characters_newlines_many_values_and_unordered_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let spec = r#"{"fields":[{"name":"n","type":"u64","fast":true},
            {"name":"k","type":"text","indexed":true,"fast":true},
            {"name":"t","type":"text","indexed":true,"positions":true}]}"#;
        let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
        let mut w = index.writer(20_000_000, 1).unwrap();
        w.add(&json!({"n":[4,9],"k":["a<b\u{5be}c","x\ny"],
            "t":{"tokens":[{"text":"zz","position":7},{"text":"aa","position":2},{"text":"zz","position":2}]}}))
            .unwrap();
        assert!(w.add(&json!({"k":{"tokens":[{"text":"a"}]}})).is_err());
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        drop(w);
        let run = |q: serde_json::Value| {
            let request: MatchRequest =
                serde_json::from_value(json!({"fast":["n","k"],"positions":[{"field":"t","value":"zz"}]})).unwrap();
            index.search(&serde_json::from_value(q).unwrap(), &request).unwrap()
        };
        for q in [
            json!({"type":"prefix","field":"k","value":"a<b\u{5be}"}),
            json!({"type":"wildcard","field":"k","pattern":"*<b\u{5be}?"}),
            json!({"type":"wildcard","field":"k","pattern":"x*y"}),
            json!({"type":"prefix","field":"k","value":"x"}),
        ] {
            assert_eq!(run(q.clone()).addresses.len(), 1, "{q}");
        }
        let m = run(json!({"type":"all"}));
        assert_eq!(numbers(&m, 0), [vec![4, 9]]);
        assert_eq!(m.columns[1], ColumnValues::Strings(vec![vec!["a<b\u{5be}c".into(), "x\ny".into()]]));
        assert_eq!(m.positions[0].rows(), [vec![2, 7]]);
        assert!(DocIndex::create(
            dir.path(),
            SchemaSpec::from_json(r#"{"fields":[{"name":"k","type":"text","indexed":true,"tokenizer":"nope"}]}"#).unwrap()
        )
        .is_err());
        assert_eq!(DocIndex::open(dir.path()).unwrap().num_docs(), 1);
    }
}
