//! Otzaria's user regex of the `Line` kind (`user_regex.rs`
//! `run_line_search` / `candidate_query` / `verify_candidates` /
//! `scan_books`), ported as Otzaria does it, under the bare-minimum rule
//! (the index holds no text: the HOST supplies the lines' texts):
//!
//! 1. The pattern's required fixed words ([`LinePlan::clauses`]) become
//!    candidate lines from the index, a guaranteed superset of the lines the
//!    text check matches (issue #15): each fragment is cut by the index's
//!    own scanner and walked over the dictionary, quote transparent,
//!    anchored at a term edge only where the pattern names a separator
//!    there (`frag`, `frag.*`, `.*frag`, `.*frag.*`); the line view breaks
//!    words where the scanner does; lines with a word too long to be a term
//!    (`LINE_FLAG_LONG_WORD`) are always added. Clauses anchored at the
//!    term's start (prefix walks) run first; once one has 10,000 postings
//!    or fewer, full-dictionary walks are skipped. A clause whose terms cover more than
//!    3,000,000 postings, or a partial fragment matching more than 50,000
//!    terms, narrows nothing worth reading and is dropped (Otzaria's
//!    `CLAUSE_POSTINGS_CAP` / `CLAUSE_MAX_TERMS`). The rest are ANDed,
//!    rarest first, inside the book filter. The candidates are the
//!    search's `hits`, in catalog order.
//! 2. No selective clause (or an index that keeps marks, whose vocalized
//!    terms the folded fragments cannot name): a FULL SCAN. `hits` is
//!    empty; the host streams every line in scope (in catalog order, as
//!    Otzaria reads the books) with [`SearchResult::line_scan_batch`];
//!    `LineRegexStatus::scope_lines` says how many lines that is.
//! 3. The engine runs the regex on Otzaria's line view of each text
//!    (`LineView`: markup, marks and quotes folded, a word boundary implied
//!    at the pattern's word edges), across all cores, and returns each
//!    line's matches as UTF-16 `(start, end)` ranges into the host's text.
//! 4. Matching lines are kept in feed order (catalog order when the host
//!    feeds so) up to 100,000 (Otzaria's `MAX_LINE_HITS`); past that the
//!    search is truncated (`SearchResult::truncated`). Every batch checks
//!    the search's cancel token.
//!
//! Drive a search through ONE feed: `line_match_batch` (candidates) or
//! `line_scan_batch` (full scan); `count_batch` is the candidate feed under
//! another name (same cursor, same cap), so do not mix it with
//! `line_match_batch`. A full scan is fed only through `line_scan_batch`.
//! `SnippetSession::locate` also works on a candidate (the whole line as the
//! window, every match marked) but feeds nothing: no cap, no progress.
//! `done` compares the lines fed with the index's lines in scope: a host
//! whose DB differs from its index also stops at the end of its own stream.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use hebrew_fts::line_regex::{
    Fragment, LinePlan, LineView, CLAUSE_MAX_TERMS, CLAUSE_POSTINGS_CAP, MAX_LINE_HITS,
};
use hebrew_fts::ExactTermsQuery;
use serde::{Deserialize, Serialize};
use tantivy::query::{BooleanQuery, Occur, Query};
use tantivy::Searcher;

use crate::index::LINE_FLAG_LONG_WORD;
use crate::search::{
    CancelToken, HitCounts, PlacedCollector, PlacedHit, SearchRequest, SearchResult, Snippet,
    SnippetSession,
};
use crate::section_scope::DocSetQuery;
use crate::{Error, LineIndex, Result};

/// Where a line-regex search stands ([`SearchResult::line_regex`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRegexStatus {
    /// No selective fixed word: the host streams every line in scope
    /// ([`SearchResult::line_scan_batch`]); otherwise it feeds the
    /// candidates' texts ([`SearchResult::line_match_batch`]).
    pub full_scan: bool,
    /// Lines to feed: the candidates, or every live line in scope.
    pub scope_lines: u64,
    /// Lines in scope fed so far (a full-scan line outside the book filter
    /// is not counted).
    pub fed: u64,
    /// Matching lines kept so far.
    pub matched: u64,
    /// The 100,000-line cap was reached: later lines are not matched.
    pub truncated: bool,
    /// Every line in scope was fed, or the cap was reached.
    pub done: bool,
}

/// The state of a line-regex search, kept in its [`SearchResult`].
pub(crate) struct LineRun {
    plan: Arc<LinePlan>,
    full_scan: bool,
    scope_lines: u64,
    fed: u64,
    matched: Vec<PlacedHit>,
    pub(crate) truncated: bool,
    books: Option<Arc<crate::search::HitScope>>,
    /// Resume: lines at or before this position are out of scope.
    after: Option<u64>,
    cancel: Option<CancelToken>,
}

impl LineRun {
    pub(crate) fn done(&self) -> bool {
        self.truncated || self.fed >= self.scope_lines
    }

    fn status(&self) -> LineRegexStatus {
        LineRegexStatus {
            full_scan: self.full_scan,
            scope_lines: self.scope_lines,
            fed: self.fed,
            matched: self.matched.len() as u64,
            truncated: self.truncated,
            done: self.done(),
        }
    }

    /// The counts of the lines matched so far (exact once done).
    pub(crate) fn counts(&self) -> HitCounts {
        let mut books = BTreeMap::<u64, u64>::new();
        for h in &self.matched {
            *books.entry(h.book_id).or_default() += 1;
        }
        HitCounts {
            total: self.matched.len() as u64,
            books: books.into_iter().collect(),
            validated: self.fed,
            exact: self.done(),
        }
    }

    /// Matches `texts` (one per `lines` entry) in parallel, then keeps the
    /// matching lines in order under the cap. Lines outside the book filter
    /// never match.
    fn feed(&mut self, lines: &[PlacedHit], texts: &[&str]) -> Result<Vec<Vec<(u32, u32)>>> {
        CancelToken::check(self.cancel.as_ref())?;
        let mut found = match_texts(&self.plan, texts, self.cancel.as_ref())?;
        for (hit, ranges) in lines.iter().zip(found.iter_mut()) {
            // a line outside the book filter, or at or before the resume
            // position, is out of scope: not counted as fed
            if self
                .books
                .as_ref()
                .is_some_and(|b| !b.admits(hit.book_id, hit.position))
                || self.after.is_some_and(|a| hit.position <= a)
            {
                ranges.clear();
                continue;
            }
            self.fed += 1;
            if self.truncated {
                ranges.clear();
                continue;
            }
            if ranges.is_empty() {
                continue;
            }
            if self.matched.len() >= MAX_LINE_HITS {
                self.truncated = true;
                ranges.clear();
                continue;
            }
            self.matched.push(*hit);
        }
        Ok(found)
    }
}

/// The matches of each text: on the caller's thread for a small batch, else
/// across the search pool (contiguous chunks, results in input order; see
/// `pools::LINE_REGEX_PARALLEL_MIN_BYTES`). Checks the cancel token per chunk.
fn match_texts(
    plan: &LinePlan,
    texts: &[&str],
    cancel: Option<&CancelToken>,
) -> Result<Vec<Vec<(u32, u32)>>> {
    let bytes: usize = texts.iter().map(|t| t.len()).sum();
    if !crate::pools::parallel(bytes, crate::pools::LINE_REGEX_PARALLEL_MIN_BYTES) {
        let mut view = LineView::default();
        return Ok(texts
            .iter()
            .map(|t| plan.match_ranges(t, &mut view))
            .collect());
    }
    use rayon::prelude::*;
    let pool = crate::pools::search_pool();
    let chunk = texts.len().div_ceil(pool.current_num_threads() * 4).max(1);
    let parts: Vec<Result<Vec<Vec<(u32, u32)>>>> = pool.install(|| {
        texts
            .par_chunks(chunk)
            .map(|part| -> Result<Vec<Vec<(u32, u32)>>> {
                CancelToken::check(cancel)?;
                let mut view = LineView::default();
                Ok(part
                    .iter()
                    .map(|t| plan.match_ranges(t, &mut view))
                    .collect())
            })
            .collect()
    });
    let mut out = Vec::with_capacity(texts.len());
    for p in parts {
        out.extend(p?);
    }
    CancelToken::check(cancel)?;
    Ok(out)
}

thread_local! {
    static VIEW: std::cell::RefCell<LineView> = std::cell::RefCell::new(LineView::default());
}

/// The snippet of a line-regex match: the whole line is the window (never
/// short: no widening), every match marked (`start`, `length`, term id 0 to
/// be numbered by the session). None when the line does not match.
pub(crate) fn line_snippet(plan: &LinePlan, text: &str) -> Option<Snippet> {
    let ranges = VIEW.with(|v| plan.match_ranges(text, &mut v.borrow_mut()));
    if ranges.is_empty() {
        return None;
    }
    let mut marks = Vec::with_capacity(ranges.len() * 3);
    for (s, e) in ranges {
        marks.extend_from_slice(&[s, e - s, 0]);
    }
    Some(Snippet {
        score: 0,
        word_distance: 0,
        window_word_count: u32::MAX as usize,
        start: 0,
        end: text.encode_utf16().count(),
        marks,
        flags: 0,
        break_at: None,
    })
}

/// True when the line matches (the count's test).
pub(crate) fn line_passes(plan: &LinePlan, text: &str) -> bool {
    VIEW.with(|v| {
        let mut v = v.borrow_mut();
        v.fill(text, false);
        plan.is_match(&v.text)
    })
}

impl SearchResult {
    /// The state of a user-regex search of Otzaria's `Line` kind; None for
    /// every other search.
    pub fn line_regex(&self) -> Option<LineRegexStatus> {
        self.line.as_ref().map(LineRun::status)
    }

    /// The matching lines kept so far (feed order), line-regex searches only.
    pub fn line_hits(&self) -> &[PlacedHit] {
        self.line.as_ref().map_or(&[], |l| l.matched.as_slice())
    }

    /// Candidate path: matches the texts of the next `texts.len()`
    /// candidates (`hits`, continuing from the previous batch). Returns each
    /// line's matches as UTF-16 `(start, end)` ranges (empty: no match, or
    /// past the cap).
    pub fn line_match_batch(&mut self, texts: &[&str]) -> Result<Vec<Vec<(u32, u32)>>> {
        let hits = &self.hits;
        let Some(line) = self.line.as_mut() else {
            return Err(Error::Unsupported("not a line-regex search".into()));
        };
        if line.full_scan {
            return Err(Error::Unsupported(
                "a full-scan line regex takes its lines through line_scan_batch".into(),
            ));
        }
        let start = line.fed as usize;
        let end = start + texts.len();
        if end > hits.len() {
            return Err(Error::Unsupported(format!(
                "line_match_batch: {} texts past the last candidate ({} of {} fed)",
                texts.len(),
                start,
                hits.len()
            )));
        }
        let lines: Vec<PlacedHit> = hits[start..end].to_vec();
        line.feed(&lines, texts)
    }

    /// Full-scan path: matches lines the host streams itself (every line in
    /// scope, in catalog order), each with its placement. Lines outside the
    /// book filter never match.
    pub fn line_scan_batch(
        &mut self,
        lines: &[PlacedHit],
        texts: &[&str],
    ) -> Result<Vec<Vec<(u32, u32)>>> {
        let Some(line) = self.line.as_mut() else {
            return Err(Error::Unsupported("not a line-regex search".into()));
        };
        if !line.full_scan {
            return Err(Error::Unsupported(
                "a narrowed line regex takes its candidates through line_match_batch".into(),
            ));
        }
        if lines.len() != texts.len() {
            return Err(Error::Unsupported(
                "line_scan_batch: one text per line".into(),
            ));
        }
        line.feed(lines, texts)
    }
}

impl LineIndex {
    /// Runs a user regex of Otzaria's `Line` kind (see the module docs).
    pub(crate) fn line_regex_search(
        &self,
        pattern: &str,
        request: &SearchRequest,
        peers: &[Arc<LineIndex>],
        cancel: Option<CancelToken>,
    ) -> Result<SearchResult> {
        let plan = Arc::new(
            hebrew_fts::user_regex::parse_line(pattern)
                .map_err(|e| Error::Unsupported(e.to_string()))?,
        );
        let searcher = self.request_searcher(peers)?;
        let books = crate::search::HitScope::of(request);
        let candidates = if self.options.keep_marks {
            None
        } else {
            self.line_candidates(&plan, &searcher, cancel.as_ref())?
        };
        CancelToken::check(cancel.as_ref())?;
        let (hits, full_scan, scope_lines) = match candidates {
            Some(query) => {
                let collector = PlacedCollector {
                    scope: books.clone(),
                    drop_sections: None,
                    keep_docs: false,
                    after: request.after_position,
                };
                let mut hits = searcher.search(query.as_ref(), &collector)?;
                if !self.catalog_ordered(&searcher) {
                    hits.sort_unstable_by_key(|h| h.position);
                }
                let n = hits.len() as u64;
                (hits, false, n)
            }
            None => (
                Vec::new(),
                true,
                scope_line_count(&searcher, books.as_deref(), request.after_position)?,
            ),
        };
        let session = SnippetSession::for_line(
            plan.clone(),
            request.context_words,
            self.options.keep_marks,
            cancel.clone(),
        );
        let mut result = SearchResult::new(hits, session);
        result.line = Some(LineRun {
            plan,
            full_scan,
            scope_lines,
            fed: 0,
            matched: Vec::new(),
            truncated: false,
            books,
            after: request.after_position,
            cancel,
        });
        Ok(result)
    }

    /// Otzaria's `candidate_query`: the lines holding every selective clause,
    /// plus the lines with a word too long to be a term (no clause can name
    /// it); None when no clause narrows the search.
    fn line_candidates(
        &self,
        plan: &LinePlan,
        searcher: &Searcher,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<Box<dyn Query>>> {
        let field = self.fields.text;
        // Clauses whose every fragment is anchored at the term's start walk
        // only the dictionary's matching prefixes; the others walk all of it.
        // Cheap clauses go first; once one narrows to a few lines, the costly
        // ones are skipped (fewer clauses: more candidates, never fewer).
        let mut order: Vec<&Vec<Fragment>> = plan.clauses.iter().collect();
        order.sort_by_key(|clause| !clause.iter().all(|f| f.start));
        let mut clauses: Vec<(u64, Box<dyn Query>)> = Vec::new();
        for clause in order {
            let cheap = clause.iter().all(|f| f.start);
            if !cheap
                && clauses
                    .iter()
                    .any(|(postings, _)| *postings <= FEW_CANDIDATES)
            {
                break;
            }
            let mut terms: BTreeSet<Vec<u8>> = BTreeSet::new();
            let mut postings = 0u64;
            let mut selective = true;
            'fragments: for fragment in clause {
                let automaton = hebrew_fts::user_regex::fragment_automaton(
                    &fragment.text,
                    fragment.start,
                    fragment.end,
                )
                .map_err(Error::Unsupported)?;
                let mut found = BTreeSet::new();
                for reader in searcher.segment_readers() {
                    let inverted = reader.inverted_index(field)?;
                    let mut stream = inverted.terms().search(&automaton).into_stream()?;
                    let mut scanned = 0u64;
                    while stream.advance() {
                        scanned += 1;
                        if scanned % 4096 == 0 {
                            CancelToken::check(cancel)?;
                        }
                        found.insert(stream.key().to_vec());
                        postings += u64::from(stream.value().doc_freq);
                        if found.len() >= CLAUSE_MAX_TERMS || postings > CLAUSE_POSTINGS_CAP {
                            selective = false;
                            break 'fragments;
                        }
                    }
                }
                terms.extend(found);
            }
            if selective {
                clauses.push((
                    postings,
                    Box::new(ExactTermsQuery::new(field, terms.into_iter().collect())),
                ));
            }
        }
        if clauses.is_empty() {
            return Ok(None);
        }
        clauses.sort_by_key(|(postings, _)| *postings);
        let must: Vec<(Occur, Box<dyn Query>)> =
            clauses.into_iter().map(|(_, q)| (Occur::Must, q)).collect();
        let narrowed: Box<dyn Query> = Box::new(BooleanQuery::new(must));
        Ok(Some(match long_word_lines(searcher)? {
            Some(long) => Box::new(BooleanQuery::new(vec![
                (Occur::Should, narrowed),
                (Occur::Should, Box::new(long)),
            ])),
            None => narrowed,
        }))
    }
}

/// A clause narrowing to this many lines or fewer makes a full-dictionary
/// walk for another clause not worth its time (the host verifies them).
const FEW_CANDIDATES: u64 = 10_000;

type Flagged = std::collections::HashMap<tantivy::index::SegmentId, Arc<Vec<tantivy::DocId>>>;
static FLAGGED: std::sync::OnceLock<std::sync::Mutex<Flagged>> = std::sync::OnceLock::new();

/// Drops the per-segment flagged-line cache (issue #40): the next line
/// search reads the flags again; a search running now keeps its `Arc`s.
pub(crate) fn clear_cache() {
    if let Some(cache) = FLAGGED.get() {
        *cache.lock().unwrap_or_else(|e| e.into_inner()) = Flagged::new();
    }
}

/// The live lines flagged [`LINE_FLAG_LONG_WORD`] (None: none, or an index
/// without line flags). Such a word is not a term, so no candidate clause
/// can name it, and the line pattern may still match it on the text.
fn long_word_lines(searcher: &Searcher) -> Result<Option<DocSetQuery>> {
    // A segment's flags never change: its flagged docs are read once and
    // kept (a few lines per segment); deletes are applied per search.
    let cache = FLAGGED.get_or_init(Default::default);
    let mut docs: Vec<Vec<tantivy::DocId>> = Vec::with_capacity(searcher.segment_readers().len());
    let mut any = false;
    for segment in searcher.segment_readers() {
        let known = cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&segment.segment_id())
            .cloned();
        let flagged = match known {
            Some(flagged) => flagged,
            None => {
                let Ok(flags) = segment.fast_fields().u64("line_flags") else {
                    return Ok(None);
                };
                let flagged: Arc<Vec<tantivy::DocId>> = Arc::new(
                    (0..segment.max_doc())
                        .filter(|&doc| {
                            flags
                                .first(doc)
                                .is_some_and(|f| f & LINE_FLAG_LONG_WORD != 0)
                        })
                        .collect(),
                );
                cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(segment.segment_id(), flagged.clone());
                flagged
            }
        };
        let alive = segment.alive_bitset();
        let found: Vec<tantivy::DocId> = flagged
            .iter()
            .copied()
            .filter(|&doc| alive.is_none_or(|a| a.is_alive(doc)))
            .collect();
        any |= !found.is_empty();
        docs.push(found);
    }
    Ok(any.then(|| DocSetQuery::new(searcher, docs)))
}

/// Live lines in scope (the book filter, or every line; past the resume
/// position `after`, when set).
fn scope_line_count(
    searcher: &Searcher,
    books: Option<&crate::search::HitScope>,
    after: Option<u64>,
) -> Result<u64> {
    if books.is_none() && after.is_none() {
        return Ok(searcher.num_docs());
    }
    let mut n = 0u64;
    for segment in searcher.segment_readers() {
        let book_column = segment.fast_fields().u64("book_id")?;
        let position_column = segment.fast_fields().u64("position")?;
        let alive = segment.alive_bitset();
        for doc in 0..segment.max_doc() {
            let position = position_column.first(doc).unwrap_or(0);
            if alive.is_none_or(|a| a.is_alive(doc))
                && books.is_none_or(|s| s.admits(book_column.first(doc).unwrap_or(0), position))
                && after.is_none_or(|a| position > a)
            {
                n += 1;
            }
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use crate::{IndexOptions, LineDoc, LineIndex, SearchOptions};

    fn build(positions: bool, texts: &[(u64, &str)]) -> (tempfile::TempDir, LineIndex) {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(
            dir.path(),
            IndexOptions {
                positions,
                keep_marks: false,
            },
        )
        .unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for (i, (book, text)) in texts.iter().enumerate() {
            w.add(&LineDoc {
                line_id: 100 + i as u64,
                position: i as u64,
                book_id: *book,
                text: (*text).into(),
                section_of: None,
                no_cross: false,
            })
            .unwrap();
        }
        w.commit(None).unwrap();
        (dir, index)
    }

    fn regex(q: &str) -> SearchOptions {
        SearchOptions {
            query: q.into(),
            user_regex: true,
            ..Default::default()
        }
    }

    #[test]
    fn candidates_then_text_matching() {
        // Hebrew words (Latin letters fold to [Aa] classes under the
        // case-insensitive parse, as in Otzaria, and make no fragments);
        // same lengths as alpha / beta / gamma / delta.
        const ALPHA: &str = "\u{05d0}\u{05dc}\u{05e4}\u{05d4}\u{05d0}";
        const BETA: &str = "\u{05d1}\u{05d9}\u{05ea}\u{05d0}";
        const GAMMA: &str = "\u{05d2}\u{05de}\u{05dc}\u{05d4}\u{05d0}";
        const DELTA: &str = "\u{05d3}\u{05dc}\u{05ea}\u{05d0}\u{05d4}";
        let owned = [
            (1, format!("{ALPHA} {BETA} {GAMMA}")),
            (1, format!("{ALPHA} {GAMMA}")),
            (2, format!("{BETA} <b>{ALPHA}</b> x {GAMMA}")),
            (2, DELTA.to_string()),
        ];
        let texts: Vec<(u64, &str)> = owned.iter().map(|(b, t)| (*b, t.as_str())).collect();
        for positions in [true, false] {
            let (_d, index) = build(positions, &texts);
            // two whole fixed words: candidates are lines holding both
            let mut r = index
                .search_options(&regex(&format!("/{ALPHA} .* {GAMMA}/")))
                .unwrap();
            let status = r.line_regex().unwrap();
            assert!(!status.full_scan);
            let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            assert_eq!(ids, vec![100, 101, 102]);
            let t: Vec<&str> = r
                .hits
                .iter()
                .map(|h| texts[(h.line_id - 100) as usize].1)
                .collect();
            let found = r.line_match_batch(&t).unwrap();
            assert_eq!(found[0], vec![(0, 16)]);
            assert!(found[1].is_empty()); // the view keeps one space: ".*" between two spaces needs a word
            assert_eq!(found[2], vec![(8, 25)]); // UTF-16 range into the source, markup inside
            let status = r.line_regex().unwrap();
            assert!(status.done && !status.truncated);
            assert_eq!(r.counts().total, 2);
            // the session's locate marks the matches, the whole line as window
            let s = r.session.locate(texts[0].1).unwrap();
            assert_eq!((s.start, s.end, s.marks[0], s.marks[1]), (0, 16, 0, 16));
        }
    }

    #[test]
    fn full_scan_when_nothing_selective() {
        let texts = [(1, "a c"), (2, "x b c")];
        let (_d, index) = build(true, &texts);
        // one-letter fixed words are not fragments: a full scan
        let mut r = index.search_options(&regex("/\\w[ ]c/")).unwrap();
        let status = r.line_regex().unwrap();
        assert!(status.full_scan);
        assert_eq!(status.scope_lines, 2);
        assert!(r.hits.is_empty());
        let lines = vec![
            crate::PlacedHit {
                position: 0,
                line_id: 100,
                book_id: 1,
                next_line_id: None,
            },
            crate::PlacedHit {
                position: 1,
                line_id: 101,
                book_id: 2,
                next_line_id: None,
            },
        ];
        let found = r
            .line_scan_batch(&lines, &[texts[0].1, texts[1].1])
            .unwrap();
        assert_eq!(found[0], vec![(0, 3)]);
        assert_eq!(found[1], vec![(2, 5)]);
        assert_eq!(r.line_hits().len(), 2);
        assert!(r.line_regex().unwrap().done);
        // the book filter limits the scope
        let mut o = regex("/\\w[ ]c/");
        o.books = Some(vec![2]);
        let r = index.search_options(&o).unwrap();
        assert_eq!(r.line_regex().unwrap().scope_lines, 1);
        // a resume puts the lines at or before its position out of scope
        let mut o = regex("/\\w[ ]c/");
        o.after_position = Some(0);
        let mut r = index.search_options(&o).unwrap();
        assert_eq!(r.line_regex().unwrap().scope_lines, 1);
        let found = r
            .line_scan_batch(&lines, &[texts[0].1, texts[1].1])
            .unwrap();
        assert!(found[0].is_empty());
        assert_eq!(found[1], vec![(2, 5)]);
        assert_eq!(r.line_hits().len(), 1);
        assert!(r.line_regex().unwrap().done);
    }

    #[test]
    fn resume_bounds_the_candidates() {
        const ALPHA: &str = "\u{05d0}\u{05dc}\u{05e4}\u{05d4}\u{05d0}";
        let both = format!("{ALPHA} x {ALPHA}");
        let owned = [
            (1, both.clone()),
            (1, "x".to_string()),
            (2, both.clone()),
            (2, both),
        ];
        let texts: Vec<(u64, &str)> = owned.iter().map(|(b, t)| (*b, t.as_str())).collect();
        let (_d, index) = build(false, &texts);
        let ids = |after: Option<u64>| -> Vec<u64> {
            let o = SearchOptions {
                after_position: after,
                ..regex(&format!("/{ALPHA} .* {ALPHA}/"))
            };
            let r = index.search_options(&o).unwrap();
            assert!(!r.line_regex().unwrap().full_scan);
            r.hits.iter().map(|h| h.line_id).collect()
        };
        assert_eq!(ids(None), vec![100, 102, 103]);
        assert_eq!(ids(Some(0)), vec![102, 103]);
        assert_eq!(ids(Some(2)), vec![103]);
        assert_eq!(ids(Some(3)), Vec::<u64>::new());
    }

    /// Issue #15: the candidate path plus the text check returns exactly the
    /// lines a full scan returns, for lines covering every way the line view
    /// and the index's scanner could disagree (quotes and their typographic
    /// forms, `''`, letters glued to digits, transparent chars, maqaf / paseq
    /// / sof pasuq, nikud, inline / breaking / sup tags, entities, bidi
    /// marks, paired readings, words too long to be terms) and a randomized
    /// set of lines and patterns.
    #[test]
    fn candidates_are_a_superset_of_the_text_check() {
        use hebrew_fts::user_regex::parse_line;
        const A: &str = "\u{05d0}\u{05d1}";
        const G: &str = "\u{05d2}\u{05d3}";
        const D: &str = "\u{05d3}\u{05d4}";
        const ATOMS: &[&str] = &[
            " ", " ", " ", ".", "\"", "'", "\u{05F4}", "\u{05F3}", "\u{2019}", "\u{201D}", "''",
            "5", "7", "\u{00B2}", "\u{05BE}", "\u{05C0}", "\u{05C3}", "\u{05C6}", "\u{05B8}",
            "\u{0591}", "<b>", "</b>", "<sup>", "</sup>", "<sub>", "<center>", "<br>", "<p>",
            "&amp;", "&nbsp;", "&x", "&;", "(", ")", "[", "]", "\u{200F}", "\u{200B}", ",", "-",
            "|", "*", "_", "<", "\u{FB2E}", "x", "Q",
        ];
        const LETTERS: &[&str] = &[
            "\u{05d0}",
            "\u{05d1}",
            "\u{05d2}",
            "\u{05d3}",
            "\u{05d4}",
            "\u{05d0}\u{05d1}",
            "\u{05d2}\u{05d3}",
            "\u{05d3}\u{05d4}",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let long = "\u{05d0}\u{05d1}".repeat(40);
        let mut lines: Vec<String> = vec![
            format!("{A} {G}"),
            format!("x.{A} {G}"),
            format!("{A}.{G} {D}"),
            format!("{G}\"{A} {G}"),
            format!("{G}\u{05F4}{A} {G}"),
            format!("{A}\u{2019} {G}"),
            format!("{A}' {G}"),
            format!("{A}'' {G}"),
            format!("{A}5 {G}"),
            format!("5{A} {G}"),
            format!("\u{00B2}{A} {G}"),
            format!("{A}\u{05BE}{G}"),
            format!("{A}\u{05C0}{G}"),
            format!("{A}\u{05C3}{G}"),
            format!("{A}\u{05C6}{G}"),
            format!("\u{05d0}\u{05B8}\u{05d1} {G}"),
            format!("{A}<b></b>{G} {D}"),
            format!("{A}<sup>1</sup> {G}"),
            format!("{A}</sup>{G} {D}"),
            format!("\u{05d0}<sup>\u{05d1}\u{05B8}</sup>\u{05d2} {G}"),
            format!("{A}<sup>{G}</sup>{D} {A}"),
            format!("{A}<center>{G}"),
            format!("{A}&amp;{G} {D}"),
            format!("{A}&nbsp;{G}"),
            format!("{A}\u{200F}{G} {D}"),
            format!("({A}) [{G}] {D}"),
            format!("{long} {G}"),
            format!("{A}{long} {G}"),
            format!("{A} {G}{long}"),
            format!("{A}-{G}, {D}"),
            format!("{A}_{G} {D}"),
        ];
        for _ in 0..400 {
            let mut line = String::new();
            for _ in 0..3 + next(10) {
                if next(3) == 0 {
                    line.push_str(ATOMS[next(ATOMS.len())]);
                } else {
                    line.push_str(LETTERS[next(LETTERS.len())]);
                }
            }
            lines.push(line);
        }
        let mut patterns: Vec<String> = [
            format!("/{A} {G}/"),
            format!("/{A}[ ,]{G}/"),
            format!("/{A}\\.{G} /"),
            format!("/{A}\"{G}[ ]/"),
            format!("/{A}'[ ]{G}/"),
            format!("/{A}''[ ]{G}/"),
            format!("/{A} 5/"),
            format!("/{A}5 {G}/"),
            format!("/\\b{A}\\b {G}/"),
            format!("/{A}\\w* {G}/"),
            format!("/\\w+{A} {G}/"),
            format!("/(?:{A}|{D}) {G}/"),
            format!("/^{A} \\w+/"),
            // edge anchors (issue #35)
            format!("/^{A}/"),
            format!("/{G}$/"),
            format!("/^{A}$/"),
            format!("/^{A}\\W?/"),
            format!("/\\W?{G}$/"),
            format!("/^{A}(?:$|)/"),
            format!("/^\\({A}\\) {G}/"),
            format!("/ {G}$/"),
            format!("/{A}-{G}, /"),
            format!("/{A}\\s+{G}/"),
            format!("/{A}\\S* {G}/"),
            format!("/{A}, {D}/"),
            format!("/{long} {G}/"),
            format!("/{A}.* {G}/"),
            format!("/{A}_{G} /"),
            format!("/[ ,]{G} {D}/"),
            format!("/{A}{A}{A}\\w*[ ,]/"),
            format!("/\\w{A}{A}{A}[ ,]/"),
        ]
        .into();
        const PIECES: &[&str] = &[
            " ", "[ ,]", "\\w*", ".*", "\"", "'", "5", "\\.", ",", "\\s", "\\b", "-",
        ];
        for _ in 0..150 {
            // a space piece somewhere makes most of them line patterns
            let mut p = String::from("/");
            let space = next(4);
            for k in 0..2 + next(4) {
                if k == space {
                    p.push_str(if next(2) == 0 { " " } else { "[ ,]" });
                }
                if next(2) == 0 {
                    p.push_str(PIECES[next(PIECES.len())]);
                } else {
                    p.push_str(LETTERS[next(LETTERS.len())]);
                }
            }
            p.push('/');
            patterns.push(p);
        }
        let texts: Vec<(u64, &str)> = lines.iter().map(|t| (1, t.as_str())).collect();
        let (_d, index) = build(false, &texts);
        let reader = index.index.reader().unwrap();
        let searcher = reader.searcher();
        let (mut narrowed, mut checked) = (0, 0);
        for pattern in &patterns {
            let Ok(plan) = parse_line(pattern) else {
                continue;
            };
            checked += 1;
            let full: Vec<u64> = (0..lines.len())
                .filter(|&i| super::line_passes(&plan, &lines[i]))
                .map(|i| 100 + i as u64)
                .collect();
            let Some(query) = index.line_candidates(&plan, &searcher, None).unwrap() else {
                continue;
            };
            narrowed += 1;
            let collector = crate::search::PlacedCollector {
                scope: None,
                drop_sections: None,
                keep_docs: false,
                after: None,
            };
            let mut candidates: Vec<u64> = searcher
                .search(query.as_ref(), &collector)
                .unwrap()
                .iter()
                .map(|h| h.line_id)
                .collect();
            candidates.sort_unstable();
            let verified: Vec<u64> = candidates
                .into_iter()
                .filter(|&id| super::line_passes(&plan, &lines[(id - 100) as usize]))
                .collect();
            assert_eq!(verified, full, "pattern {}", pattern.escape_unicode());
        }
        assert!(
            checked > 60 && narrowed > 40,
            "checked {checked}, narrowed {narrowed}"
        );
    }

    /// A batch big enough for the search pool gives exactly the results of
    /// one-line batches (each on the caller's thread): line regex feed, full
    /// scan, count and locate (issue #24).
    #[test]
    fn pooled_batches_equal_sequential() {
        const ALPHA: &str = "\u{05d0}\u{05dc}\u{05e4}\u{05d4}";
        const GAMMA: &str = "\u{05d2}\u{05de}\u{05dc}\u{05d4}";
        let owned: Vec<String> = (0..600)
            .map(|i| {
                let w = [
                    ALPHA,
                    "\u{05d1}\u{05d9}\u{05ea}",
                    GAMMA,
                    "\u{05d3}\u{05dc}\u{05ea}",
                    "\u{05e9}\u{05dc}\u{05d5}\u{05dd}",
                ];
                (0..12)
                    .map(|j| w[(i * 7 + j * 3 + i / 5) % 5])
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        let texts: Vec<(u64, &str)> = owned.iter().map(|t| (1, t.as_str())).collect();
        let total: usize = owned.iter().map(String::len).sum();
        assert!(
            total > crate::pools::PARALLEL_MIN_BYTES
                && owned[0].len() < crate::pools::LINE_REGEX_PARALLEL_MIN_BYTES
        );
        let (_d, index) = build(false, &texts);
        let text_of = |id: u64| texts[(id - 100) as usize].1;
        // full scan
        let o = regex(r"/\w{4} \w{3}$/");
        let lines: Vec<crate::PlacedHit> = (0..owned.len() as u64)
            .map(|i| crate::PlacedHit {
                position: i,
                line_id: 100 + i,
                book_id: 1,
                next_line_id: None,
            })
            .collect();
        let all: Vec<&str> = owned.iter().map(String::as_str).collect();
        let mut r = index.search_options(&o).unwrap();
        assert!(r.line_regex().unwrap().full_scan);
        let pooled = r.line_scan_batch(&lines, &all).unwrap();
        let mut r = index.search_options(&o).unwrap();
        let single: Vec<_> = (0..all.len())
            .flat_map(|i| r.line_scan_batch(&lines[i..=i], &all[i..=i]).unwrap())
            .collect();
        assert_eq!(pooled, single);
        assert!(pooled.iter().filter(|m| !m.is_empty()).count() > 50);
        // candidate feed
        let o = regex(&format!("/{ALPHA} .* {GAMMA}/"));
        let mut r = index.search_options(&o).unwrap();
        assert!(!r.line_regex().unwrap().full_scan);
        let t: Vec<&str> = r.hits.iter().map(|h| text_of(h.line_id)).collect();
        let pooled = r.line_match_batch(&t).unwrap();
        let mut r = index.search_options(&o).unwrap();
        let single: Vec<_> = t
            .iter()
            .flat_map(|x| r.line_match_batch(&[x]).unwrap())
            .collect();
        assert_eq!(pooled, single);
        // count and locate (distance checked on the text: no positions)
        let o = SearchOptions {
            query: format!("{ALPHA} {GAMMA}"),
            proximity: Some(crate::ProximitySpec::AnyOrder { distance: 1 }),
            ..Default::default()
        };
        let mut r = index.search_options(&o).unwrap();
        assert!(r.count_needs_text());
        let t: Vec<&str> = r.hits.iter().map(|h| text_of(h.line_id)).collect();
        assert!(t.iter().map(|x| x.len()).sum::<usize>() > crate::pools::PARALLEL_MIN_BYTES);
        let pooled = r.count_batch(&t).unwrap();
        let located = r.session.locate_many(&t);
        let mut r = index.search_options(&o).unwrap();
        let single: usize = t.iter().map(|x| r.count_batch(&[x]).unwrap()).sum();
        assert_eq!(pooled, single);
        assert!(pooled > 0);
        let one: Vec<_> = t.iter().map(|x| r.session.locate(x)).collect();
        assert_eq!(format!("{located:?}"), format!("{one:?}"));
    }

    /// The lines a line-regex search returns (candidates checked on their
    /// text, or the full scan over every line), and whether it scanned.
    fn found_lines(index: &LineIndex, texts: &[(u64, &str)], raw: &str) -> (Vec<u64>, bool) {
        let mut r = index.search_options(&regex(raw)).unwrap();
        let full_scan = r.line_regex().unwrap().full_scan;
        let (ids, found) = if full_scan {
            let lines: Vec<crate::PlacedHit> = (0..texts.len() as u64)
                .map(|i| crate::PlacedHit {
                    position: i,
                    line_id: 100 + i,
                    book_id: texts[i as usize].0,
                    next_line_id: None,
                })
                .collect();
            let all: Vec<&str> = texts.iter().map(|t| t.1).collect();
            (
                lines.iter().map(|h| h.line_id).collect::<Vec<_>>(),
                r.line_scan_batch(&lines, &all).unwrap(),
            )
        } else {
            let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            let t: Vec<&str> = ids.iter().map(|&id| texts[(id - 100) as usize].1).collect();
            let found = r.line_match_batch(&t).unwrap();
            (ids, found)
        };
        let ids = ids
            .into_iter()
            .zip(found)
            .filter(|(_, m)| !m.is_empty())
            .map(|(id, _)| id)
            .collect();
        (ids, full_scan)
    }

    /// Issue #35 (Otzaria 7.0.0 line anchors; its
    /// anchored_line_patterns_search_and_paint_like_the_book_view,
    /// a_bracket_enumerator_glued_to_the_word_is_part_of_it and
    /// anchored_candidate_filter_preserves_transparent_boundaries): an edge
    /// `^` / `$` anchors the line past its numbering, the search returns what
    /// the text check says on both index flavours, through the candidates
    /// or the full scan, and the enumerator is not marked.
    #[test]
    fn anchored_line_patterns_on_both_flavours() {
        const VY: &str = "\u{05d5}\u{05d9}\u{05d0}\u{05de}\u{05e8}";
        const EL: &str = "\u{05d0}\u{05dc}\u{05d4}\u{05d9}\u{05dd}";
        const SEFER: &str = "\u{05e1}\u{05e4}\u{05e8}";
        const TORAH: &str = "\u{05ea}\u{05d5}\u{05e8}\u{05d4}";
        const BOKER: &str = "\u{05d1}\u{05e7}\u{05e8}";
        const G: &str = "\u{05d2}";
        const A: &str = "\u{05d0}";
        let owned = [
            format!("({G}) {VY} {EL} \u{05d9}\u{05d4}\u{05d9}"), // 100
            format!("{VY} \u{05de}\u{05e9}\u{05d4} \u{05d0}\u{05dc}"), // 101
            format!("{A}\u{05d6} {VY} {EL}"),                    // 102
            format!("[\u{05d9}{A}] {VY} \u{05d9}\u{05d4}\u{05d5}"), // 103
            format!("\u{05e2}\u{05e8}\u{05d1} {BOKER} {{\u{05e4}}}"), // 104
            SEFER.to_string(),                                   // 105
            format!("{SEFER} {TORAH}"),                          // 106
            format!("[{A}]{VY} \u{05d6}\u{05d4}"),               // 107
            format!("{EL}[{A}]"),                                // 108
            format!("{EL} [{A}]"),                               // 109
            format!("{SEFER}.{SEFER}"),                          // 110
            format!("{SEFER}[{A}]"),                             // 111
            format!("[{A}]{SEFER}"),                             // 112
            format!("({A}) {SEFER}"),                            // 113
            format!("{SEFER} {{\u{05e4}}}"),                     // 114
            format!("\u{05d4}{SEFER}\u{05d9}\u{05dd}"),          // 115
        ];
        let texts: Vec<(u64, &str)> = owned.iter().map(|t| (1, t.as_str())).collect();
        for positions in [true, false] {
            let (_d, index) = build(positions, &texts);
            for (raw, expected, full_scan) in [
                (format!("/^{VY}/"), vec![100, 101, 103], false),
                (format!(r"/^\({G}\) {VY}/"), vec![100], false),
                (format!("/^{SEFER}$/"), vec![105, 113, 114], false),
                (format!("/{BOKER}$/"), vec![104], false),
                (format!("/{EL}$/"), vec![102, 109], false),
                (
                    r"/^\S+ \S+$/".to_string(),
                    vec![103, 104, 106, 107, 109, 113, 114],
                    true,
                ),
                (format!(r"/{VY} \S+/"), vec![100, 101, 102, 103, 107], false),
            ] {
                let (ids, scanned) = found_lines(&index, &texts, &raw);
                assert_eq!(
                    (ids, scanned),
                    (expected, full_scan),
                    "{} positions {positions}",
                    raw.escape_unicode()
                );
            }
            // the search equals the text check, line by line
            for raw in [
                format!("/^{SEFER}/"),
                format!("/^{SEFER}(?:$|)/"),
                format!("/{SEFER}$/"),
                format!("/^{SEFER}$/"),
                format!(r"/^{SEFER}\W?/"),
                format!(r"/\W?{SEFER}$/"),
            ] {
                let plan = hebrew_fts::user_regex::parse_line(&raw).unwrap();
                let expected: Vec<u64> = (0..texts.len())
                    .filter(|&i| super::line_passes(&plan, texts[i].1))
                    .map(|i| 100 + i as u64)
                    .collect();
                assert_eq!(
                    found_lines(&index, &texts, &raw).0,
                    expected,
                    "{}",
                    raw.escape_unicode()
                );
            }
            // an optional empty branch changes nothing; the count agrees
            let mut r = index
                .search_options(&regex(&format!("/^{SEFER}/")))
                .unwrap();
            let t: Vec<&str> = r
                .hits
                .iter()
                .map(|h| texts[(h.line_id - 100) as usize].1)
                .collect();
            r.line_match_batch(&t).unwrap();
            assert_eq!(
                r.counts().total as usize,
                found_lines(&index, &texts, &format!("/^{SEFER}(?:$|)/"))
                    .0
                    .len()
            );
            // the enumerator is not marked: the mark starts at the word
            let mut r = index.search_options(&regex(&format!("/^{VY}/"))).unwrap();
            let s = r.session.locate(texts[0].1).unwrap();
            assert_eq!((s.marks[0], s.marks[1]), (4, 5));
        }
    }
}
