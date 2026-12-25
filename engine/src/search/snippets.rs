//! Port of FtsLib `SnippetWindowLocator.cs` + `SnippetDescriptor.cs`
//! (KitveiHakodesh, current), step for step.
//!
//! Locates the snippet window in a line of raw HTML for a prepared query and
//! describes it as offsets. Emits NO text: no HTML, no stripped copy.
//! Rendering is the consumer's job (the page).
//!
//! Single pass; the raw HTML is scanned exactly once:
//!   1. [`TextTokens`] tokenizes it, producing tokens with raw positions AND
//!      cumulative visible-char offsets.
//!   2. A sliding window finds the tightest token window covering all query
//!      groups.
//!   3. `expand_window` widens it by context words, reading the token list
//!      only.
//!   4. `collect_mark_ranges` walks the tokens inside the window and records
//!      the matched ones: those of a full occurrence of the query inside the
//!      window (`occurrence_marks`, issue #4).
//!
//! All offsets are UTF-16 code units into the source string, as in FtsLib,
//! so the page's existing renderer consumes them unchanged.
//!
//! Query state (the term→group map) lives in [`PreparedQueryGroups`]: built
//! once per query, shared read-only. The locator holds only per-call scratch,
//! reused across calls with no per-call heap allocation; the descriptor it
//! returns views that scratch. One locator per thread.
//!
//! An index with positions counts a window's span in words
//! ([`SnippetWindowLocator::set_word_span`]); among windows equally tight in words
//! the best is the one nearest to the query as typed (`pick_window`).
//!
//! Sections: [`query_groups`] (the prepared query: term -> group map),
//! [`from_positions`] (snippets located from the index positions),
//! [`session`] (a search's snippet session: [`SnippetSession`](session::SnippetSession),
//! [`Snippet`](session::Snippet), [`WordWindow`](session::WordWindow), [`HitLines`](session::HitLines)).

use crate::search::snippets::query_groups::PreparedQueryGroups;
use crate::tokenizer::html_tokenizer::{TextToken, TextTokens};

/// Words of context on each side of the match (FtsLib
/// `SnippetDescriptorPipeline.DefaultContextWords`).
pub const DEFAULT_CONTEXT_WORDS: usize = 8;

/// Safety ceiling in visible chars. Only fires for pathologically long lines
/// (e.g. a single paragraph with no word breaks).
const SAFETY_CEILING: usize = 4000;

/// [`SnippetWindowLocator`]'s per-token ordinal for a token that is no query term.
const NO_TERM: u32 = u32::MAX;

/// Otzaria's word proximity, checked on the line's tokens (the index's word
/// positions: both come from the same scanner, one position per token,
/// except a paired reading's second reading, which shares its first
/// reading's position).
///
/// - `Ordered { gaps }`: groups in query order at positions
///   `p0 < p1 < ...`, with `p[i+1] - p[i] - 1 <= gaps[i]` (words BETWEEN
///   each consecutive pair).
/// - `AnyOrder { max_span }`: every group at its own token, in any order,
///   the last at most `max_span` positions after the first.
///
/// The located window is the TIGHTEST window (raw char span, ties = the
/// earliest; or words, see [`SnippetWindowLocator::set_word_span`]) that
/// satisfies the rule, so the snippet always shows a valid
/// occurrence; marks are the tokens of every full occurrence (this rule)
/// inside the expanded window (issue #4).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Proximity {
    /// One limit per consecutive pair of groups (`group_count - 1` entries).
    Ordered { gaps: Vec<u32> },
    /// One window for all groups.
    AnyOrder { max_span: u32 },
}

/// Scratch for [`SnippetWindowLocator::locate_proximity_tokenized`], reused
/// across lines (no per-line allocation once grown).
#[derive(Default)]
struct ProximityScratch {
    /// Ordered: (token, latest chain start) for the groups so far / next.
    chain: Vec<(usize, usize)>,
    next: Vec<(usize, usize)>,
    /// Ordered: sliding maximum of chain starts.
    deque: std::collections::VecDeque<(usize, usize)>,
    /// Any order: term tokens per group inside the window.
    coverage: Vec<u32>,
    /// Any order: per group, the window's tokens it can take, in order.
    in_window: Vec<std::collections::VecDeque<usize>>,
    /// Any order matching, kept incrementally: group matched to each token
    /// (or FREE), token matched to each group (or FREE).
    owner: Vec<usize>,
    taken: Vec<usize>,
    /// Visit marks of the current augmenting search (`generation`).
    stamp: Vec<u32>,
    generation: u32,
    /// Augmenting path: (group, next candidate index in its `in_window`).
    stack: Vec<(usize, usize)>,
}

impl ProximityScratch {
    /// Readies the any-order state for `n` tokens and `k` groups.
    fn reset_any_order(&mut self, n: usize, k: usize) {
        self.coverage.clear();
        self.coverage.resize(k, 0);
        self.in_window.resize_with(k, Default::default);
        self.in_window.iter_mut().for_each(|d| d.clear());
        self.owner.clear();
        self.owner.resize(n, FREE);
        self.taken.clear();
        self.taken.resize(k, FREE);
        self.stamp.clear();
        self.stamp.resize(n, 0);
        self.generation = 0;
    }

    /// Token `t` (groups `gs`) enters the window at its right (`front`:
    /// back at its left, undoing [`Self::remove_front`]).
    fn add(&mut self, t: usize, gs: &[usize], front: bool, w: &mut WindowCounts) {
        w.terms += 1;
        for &g in gs {
            w.covered += usize::from(self.coverage[g] == 0);
            self.coverage[g] += 1;
            if front {
                self.in_window[g].push_front(t);
            } else {
                self.in_window[g].push_back(t);
            }
        }
    }

    /// The window's leftmost token `t` leaves; its group, if matched, is freed.
    fn remove_front(&mut self, t: usize, gs: &[usize], w: &mut WindowCounts) {
        if gs.is_empty() {
            return;
        }
        w.terms -= 1;
        for &g in gs {
            self.coverage[g] -= 1;
            w.covered -= usize::from(self.coverage[g] == 0);
            let front = self.in_window[g].pop_front();
            debug_assert_eq!(front, Some(t));
        }
        let holder = self.owner[t];
        if holder != FREE {
            self.owner[t] = FREE;
            self.taken[holder] = FREE;
            w.matched -= 1;
        }
    }

    /// Whether every group can take its own token in the window: augments
    /// only the free groups of the kept matching.
    fn complete(&mut self, k: usize, w: &mut WindowCounts) -> bool {
        if w.covered < k || w.terms < k {
            return false;
        }
        for g in 0..k {
            if self.taken[g] == FREE {
                if !self.augment(g) {
                    return false;
                }
                w.matched += 1;
            }
        }
        true
    }

    /// Kuhn's augmenting path from the free group `start`, iterative; on
    /// success the path is flipped and `start` is matched.
    fn augment(&mut self, start: usize) -> bool {
        self.generation += 1;
        let generation = self.generation;
        self.stack.clear();
        self.stack.push((start, 0));
        while let Some(&(g, i)) = self.stack.last() {
            let Some(&t) = self.in_window[g].get(i) else {
                self.stack.pop();
                continue;
            };
            self.stack.last_mut().expect("non-empty").1 = i + 1;
            if self.stamp[t] == generation {
                continue;
            }
            self.stamp[t] = generation;
            let holder = self.owner[t];
            if holder == FREE {
                for &(h, next) in &self.stack {
                    let token = self.in_window[h][next - 1];
                    self.owner[token] = h;
                    self.taken[h] = token;
                }
                return true;
            }
            self.stack.push((holder, 0));
        }
        false
    }
}

/// Any-order window counters: groups covered, term tokens, matched groups.
#[derive(Default)]
struct WindowCounts {
    covered: usize,
    terms: usize,
    matched: usize,
}

/// What a locate returns for a text that passes (issues #14 / #23; FtsLib
/// `SnippetMatchMode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// The best window and the marks of its occurrences (the default,
    /// unchanged).
    #[default]
    BestWindow,
    /// The whole text: the window is `[0, text length)` and the marks are
    /// the tokens of EVERY full occurrence in the text, by the best window's
    /// own rule (issue #4: distance / order, proximity, a phrase, crossing
    /// the break; partial matching and no distance: every query-term token).
    /// The pass decision, `score` and `word_distance` are the best window's.
    AllMatches,
}

/// Ints per entry in [`SnippetDescriptor::mark_ranges`]: start, length, term
/// ordinal.
pub const MARK_STRIDE: usize = 3;

/// WHERE a snippet is in its source text. Offsets are UTF-16 units into the
/// string the locator was given.
#[derive(Debug, Clone, Copy)]
pub struct SnippetDescriptor<'a> {
    /// True when every query group was found in the source (and, if ordered
    /// matching was required, in query order).
    pub is_match: bool,
    /// Raw char span of the tightest window covering all query groups.
    /// Smaller = terms closer together. `usize::MAX` = at least one group
    /// absent.
    pub score: usize,
    /// Words between the leftmost and rightmost matched tokens in the
    /// tightest window. 0 = adjacent. `usize::MAX` = no match.
    pub word_distance: usize,
    /// Visible words the window spans after context expansion. 0 when there
    /// is no match.
    pub window_word_count: usize,
    /// The window as raw offsets `[snap_start, snap_end)`. 0/0 when no match.
    pub snap_start: usize,
    /// End of the window, exclusive.
    pub snap_end: usize,
    /// "…" belongs before the window (it starts mid-text).
    pub leading_ellipsis: bool,
    /// "…" belongs after the window (it ends before the source does).
    pub trailing_ellipsis: bool,
    /// Every highlighted token as flat (rawStart, rawLength, termOrdinal)
    /// triples, document order, length clipped to `snap_end`. A view over
    /// the locator's reused scratch: valid until its next `locate`.
    pub mark_ranges: &'a [usize],
    /// The best window's own matched words, no context: their term ordinals
    /// (see [`SnippetWindowLocator::last_window_terms`]). A view, as `mark_ranges`.
    pub window_terms: &'a [u32],
}

impl SnippetDescriptor<'_> {
    const NO_MATCH: SnippetDescriptor<'static> = SnippetDescriptor {
        is_match: false,
        score: usize::MAX,
        word_distance: usize::MAX,
        window_word_count: 0,
        snap_start: 0,
        snap_end: 0,
        leading_ellipsis: false,
        trailing_ellipsis: false,
        mark_ranges: &[],
        window_terms: &[],
    };

    /// The marks as (start, length, term ordinal).
    pub fn marks(&self) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        self.mark_ranges
            .chunks_exact(MARK_STRIDE)
            .map(|m| (m[0], m[1], m[2]))
    }
}

/// The locator. Holds per-call scratch only; see module docs.
pub struct SnippetWindowLocator {
    context_words: usize,
    text_tokens: TextTokens,
    /// Per token of the current text: its term ordinal in the prepared query,
    /// or [`NO_TERM`]. Looked up ONCE per token; the window search, the order
    /// check and the marks all read it instead of re-hashing the token
    /// (FtsLib looks the same token up in each stage; same answers).
    ordinals: Vec<u32>,
    group_count: Vec<usize>,
    mark_ranges: Vec<usize>,
    /// Groups a window must cover; 0 = all of them (FtsLib). See
    /// [`set_min_groups`](Self::set_min_groups).
    min_groups: usize,
    proximity: ProximityScratch,
    /// Cross-line: the index of the next line's first token after
    /// [`tokenize_pair`](Self::tokenize_pair) (None after
    /// [`tokenize`](Self::tokenize)). While set, every window must cross
    /// the break: a matched token on each line.
    break_token: Option<usize>,
    /// UTF-16 offset of the break (the joining `\n`) in the joined text.
    break_utf16: usize,
    /// After [`tokenize_positioned`](Self::tokenize_positioned): each
    /// token's term id in the caller's term list (or `NO_TERM`), read off
    /// the index positions instead of hashing the token. The locate calls
    /// then need a term map (`*_mapped`).
    token_terms: Vec<u32>,
    positioned: bool,
    /// Scratch for a matched token's word in `tokenize_positioned`.
    word: String,
    /// Scratch for the occurrence marks (issue #4).
    marks: MarkScratch,
    /// See [`set_match_mode`](Self::set_match_mode).
    match_mode: MatchMode,
    /// Scratch for [`find_all_matches`](Self::find_all_matches).
    unquoted: String,
    run: Vec<usize>,
    /// See [`set_word_span`](Self::set_word_span).
    word_span: bool,
    /// The last passing locate's best window as the word positions of its
    /// end tokens (see [`last_window_positions`](Self::last_window_positions)).
    last_window: Option<(usize, usize)>,
    /// See [`force_window_positions`](Self::force_window_positions).
    forced_window: Option<(usize, usize)>,
    /// See [`set_window_terms`](Self::set_window_terms).
    window: WindowScratch,
}

impl Default for SnippetWindowLocator {
    fn default() -> Self {
        Self::new(DEFAULT_CONTEXT_WORDS)
    }
}

impl SnippetWindowLocator {
    /// A locator with `context_words` of context per side, tokenizing with
    /// marks stripped (the `hebrew` field convention).
    pub fn new(context_words: usize) -> SnippetWindowLocator {
        Self::with_tokens(context_words, TextTokens::default())
    }

    /// A locator whose tokenizer keeps nikud/te'amim (for `hebrew_marked`
    /// fields; the prepared terms then carry marks too).
    pub fn keeping_marks(context_words: usize) -> SnippetWindowLocator {
        Self::with_tokens(context_words, TextTokens::keeping_marks())
    }

    /// Reads every text as parts from now on (an index whose schema opts in
    /// to texts built of parts, [`crate::index::lines::LineFields::text_parts`]).
    pub fn reading_parts(mut self, parts: bool) -> SnippetWindowLocator {
        self.text_tokens = std::mem::take(&mut self.text_tokens).with_parts(parts);
        self
    }

    /// True when texts are read as parts ([`Self::reading_parts`]).
    pub fn reads_parts(&self) -> bool {
        self.text_tokens.reads_parts()
    }

    fn with_tokens(context_words: usize, text_tokens: TextTokens) -> SnippetWindowLocator {
        SnippetWindowLocator {
            context_words,
            text_tokens,
            ordinals: Vec::new(),
            group_count: vec![0; 8],
            mark_ranges: Vec::with_capacity(24),
            min_groups: 0,
            proximity: ProximityScratch::default(),
            break_token: None,
            break_utf16: 0,
            token_terms: Vec::new(),
            positioned: false,
            word: String::new(),
            marks: MarkScratch::default(),
            match_mode: MatchMode::BestWindow,
            unquoted: String::new(),
            run: Vec::new(),
            word_span: false,
            last_window: None,
            forced_window: None,
            window: WindowScratch { on: true, ..Default::default() },
        }
    }

    /// What the locate calls return for a passing text (see [`MatchMode`]).
    /// All matches needs the whole text tokenized: use it with
    /// [`tokenize`](Self::tokenize) / [`tokenize_pair`](Self::tokenize_pair),
    /// not [`tokenize_positioned`](Self::tokenize_positioned) (which stops early).
    pub fn set_match_mode(&mut self, mode: MatchMode) {
        self.match_mode = mode;
    }

    /// The tightest-window rule (issue #21). False (the default): FtsLib's
    /// rule, the window spanning the fewest UTF-16 units. True: the window
    /// spanning the fewest WORD positions; on a tie the one with the typed
    /// words in query order, then the one of typed words only, then the
    /// earliest (`pick_window`; no typed words known,
    /// [`PreparedQueryGroups::with_typed`]: the earliest): the rule an
    /// index with positions applies during the search (from the postings,
    /// see [`tokenize_occurrences`](Self::tokenize_occurrences)), so a text
    /// located afterwards picks the same window. The two rules differ only
    /// in the occurrence chosen (measured on the full library: 0.1-3% of
    /// the hits) and, through it, rarely in a distance filter: that filter
    /// reads the chosen window's words, so a line whose character-tightest
    /// window is too far apart in words but whose word-tightest one is not
    /// passes under the word rule only.
    pub fn set_word_span(&mut self, on: bool) {
        self.word_span = on;
    }

    /// The best window the last locate call found, as the word positions of
    /// its first and last matched tokens (None: that call did not match).
    /// After [`tokenize_occurrences`](Self::tokenize_occurrences) this is the
    /// window decided from the index positions with no text: a word-level
    /// descriptor that [`force_window_positions`](Self::force_window_positions)
    /// turns into text offsets later, without searching for the window again.
    pub fn last_window_positions(&self) -> Option<(usize, usize)> {
        self.last_window
    }

    /// Whether the locate calls choose among equally tight windows and keep
    /// the best one's words ([`last_window_terms`](Self::last_window_terms)).
    /// On by default; off for a caller that only asks whether a line matches
    /// (what matches, and at what distance, is the same).
    pub fn set_window_terms(&mut self, on: bool) {
        self.window.on = on;
    }

    /// The matched words of the last passing locate's best window, with no
    /// context word: their term ordinals in word order (the words of one
    /// position, a paired reading's, by ordinal, each once); in order or with a
    /// proximity, the words of its occurrences only. The same from the text
    /// and from the index positions. Empty: no match, or
    /// [`set_window_terms`](Self::set_window_terms) off.
    pub fn last_window_terms(&self) -> &[u32] {
        &self.window.terms
    }

    /// Makes the NEXT locate call use this best window instead of searching
    /// for one: `(left, right)` are the word positions of its first and last
    /// matched tokens (a [`last_window_positions`](Self::last_window_positions)
    /// value). The call then only expands it by the context, marks its
    /// occurrences and reports its offsets on the tokenized text, by the same
    /// rules as a located window. No matched token at either position (the
    /// text disagrees with the positions): no match. Consumed by that call.
    pub fn force_window_positions(&mut self, window: Option<(usize, usize)>) {
        self.forced_window = window;
    }

    /// The current [`MatchMode`].
    pub fn match_mode(&self) -> MatchMode {
        self.match_mode
    }

    /// Every occurrence of `prepared`'s terms in `text` (find in an open
    /// text, no index; issues #14 / #23, FtsLib `FindAllMatches`) as flat
    /// (start, length, term ordinal) triples, document order, UTF-16
    /// offsets; the same word rules as the locate calls (HTML, entities,
    /// marks as this locator's tokenizer treats them).
    ///
    /// `phrase`: only tokens of a run of consecutive positions holding
    /// groups 0, 1, ... in order (repeated and overlapping runs all count;
    /// a token is listed once); else every term token. Quotes as the walks
    /// read them: a token matches as written or without its quotes (a
    /// quote-free word finds `X"Y`); `ignore_quotes`: also a typed quote is
    /// ignored (the prepared terms must then be quote-free, as
    /// `from_text_words` makes them). The view is valid until the next call.
    pub fn find_all_matches(
        &mut self,
        text: &str,
        prepared: &PreparedQueryGroups,
        phrase: bool,
        ignore_quotes: bool,
    ) -> &[usize] {
        self.mark_ranges.clear();
        if text.is_empty() || prepared.is_empty() {
            return &self.mark_ranges;
        }
        let k = prepared.group_count();
        let keep = self.text_tokens.keeps_marks();
        let parts = self.text_tokens.reads_parts();
        let SnippetWindowLocator { text_tokens, ordinals, mark_ranges, marks, unquoted, run, break_token, positioned, .. } =
            self;
        // Quotes as the walks read them (Otzaria's QuoteTransparent, the
        // index terms keep them): a token matches as written, or with its
        // quotes removed (a quote-free word finds the quoted token; a typed
        // quote still needs it). `ignore_quotes`: the words are quote-free
        // too, so only the second form can match.
        let mut lookup = |norm: &str| -> u32 {
            if !ignore_quotes {
                if let Some(p) = prepared.get(norm) {
                    return p.ordinal as u32;
                }
            }
            if !norm.bytes().any(crate::tokenizer::character_classifier::is_term_quote_byte) {
                return if ignore_quotes { prepared.get(norm).map_or(NO_TERM, |p| p.ordinal as u32) } else { NO_TERM };
            }
            unquoted.clear();
            unquoted.extend(norm.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)));
            if unquoted.is_empty() {
                return NO_TERM;
            }
            prepared.get(unquoted.as_str()).map_or(NO_TERM, |p| p.ordinal as u32)
        };
        if !phrase || k <= 1 {
            // every term token: straight off the scan, no token list kept
            // (the same words, offsets and marks as `tokenize`)
            crate::tokenizer::html_tokenizer::scan_parts(text, keep, parts, |word, span| {
                let ordinal = lookup(word);
                if ordinal != NO_TERM {
                    mark_ranges.extend([span.utf16_start, span.utf16_end - span.utf16_start, ordinal as usize]);
                }
            });
            return mark_ranges;
        }
        // as `tokenize`: the locate calls then read this text
        text_tokens.tokenize(text);
        *break_token = None;
        *positioned = false;
        let tokens = text_tokens.tokens();
        ordinals.clear();
        ordinals.extend(tokens.iter().map(|t| lookup(text_tokens.norm_of(t))));
        let n = tokens.len();
        let mask = &mut marks.mask;
        mask.clear();
        mask.resize(n, false);
        for t in 0..n {
            if !in_group(ordinals, prepared, t, 0) {
                continue;
            }
            let p = tokens[t].position;
            run.clear();
            run.push(t);
            let mut u = t;
            for g in 1..k {
                // the token holding group g at position p + g (a paired
                // reading puts two tokens at one position)
                while u < n && tokens[u].position < p + g {
                    u += 1;
                }
                let mut v = u;
                while v < n && tokens[v].position == p + g && !in_group(ordinals, prepared, v, g) {
                    v += 1;
                }
                if v < n && tokens[v].position == p + g {
                    run.push(v);
                } else {
                    break;
                }
            }
            if run.len() == k {
                for (g, &v) in run.iter().enumerate() {
                    mask[v] = true;
                    // both readings of a paired reading that fill the group
                    let mut w = v + 1;
                    while w < n && tokens[w].position == tokens[v].position {
                        if in_group(ordinals, prepared, w, g) {
                            mask[w] = true;
                        }
                        w += 1;
                    }
                }
            }
        }
        collect_mark_ranges(tokens, ordinals, 0, usize::MAX, mark_ranges, Some((&mask[..], 0)));
        mark_ranges
    }

    /// Partial matching (Otzaria's wordMatchMode anyWord / mostWords /
    /// atLeast): a window needs only `min_groups` distinct query groups, the
    /// tightest such window wins, and the order check is skipped (Otzaria:
    /// with words allowed to be missing, order and distance have no
    /// meaning). 0, or a value of at least the group count, restores FtsLib's
    /// all-groups rule.
    pub fn set_min_groups(&mut self, min_groups: usize) {
        self.min_groups = min_groups;
    }

    /// The core locate. `prepared` is the query's immutable term→group map.
    /// `require_ordered`: also demand the groups appear in query order.
    /// `original_group_count`: overrides the WordDistance denominator so
    /// skipped wildcards still count as a slot (0 = use the prepared count).
    pub fn locate(
        &mut self,
        raw_html: &str,
        prepared: &PreparedQueryGroups,
        require_ordered: bool,
        original_group_count: usize,
    ) -> SnippetDescriptor<'_> {
        if raw_html.is_empty() || prepared.is_empty() {
            return SnippetDescriptor::NO_MATCH;
        }
        self.tokenize(raw_html);
        self.locate_tokenized(prepared, require_ordered, original_group_count)
    }

    /// Tokenizes `raw_html` for [`locate_tokenized`](Self::locate_tokenized):
    /// a caller locating several prepared queries over the same text (phrase
    /// alternatives, a negative filter) scans it once. The tokens depend only
    /// on the text, so the result equals calling [`locate`](Self::locate)
    /// for each query.
    pub fn tokenize(&mut self, raw_html: &str) {
        self.text_tokens.tokenize(raw_html);
        self.break_token = None;
        self.positioned = false;
    }

    /// [`tokenize`](Self::tokenize) for a locate call with a forced window
    /// ending at word position `right`
    /// ([`force_window_positions`](Self::force_window_positions)): the scan
    /// stops `context + 2` tokens past that position, as only those tokens
    /// decide the snippet (the window's last token is at most the last one at
    /// `right`; its context, and one more token that tells the window is not
    /// at the text's end, follow it; issue #55 item 71). Not for
    /// [`MatchMode::AllMatches`], whose window is the whole text.
    pub fn tokenize_through_window(&mut self, raw_html: &str, right: usize) {
        self.text_tokens.tokenize_through(raw_html, right, self.context_words.saturating_add(2));
        self.break_token = None;
        self.positioned = false;
    }

    /// Tokenizes `text` for the `*_mapped` locate calls, taking each token's
    /// term from the index positions instead of hashing it: one scan that
    /// keeps no normalized text and stops once the words after the last
    /// matched position can no longer reach a window or its context.
    ///
    /// `text` is one or more lines joined (`line_starts`: each line's byte
    /// start, the first 0); `occurrences[k]` holds line k's matched
    /// `(position, term id)` pairs from the postings (positions local to
    /// the line, sorted), `terms[id]` the term's text. Every occurrence is
    /// checked against the word the scanner finds there (paired readings
    /// share a position: the word picks its own term). False when the text
    /// and the positions disagree (a text that is not the indexed one): the
    /// caller then falls back to [`tokenize`](Self::tokenize).
    pub fn tokenize_positioned<T: AsRef<str>>(
        &mut self,
        text: &str,
        line_starts: &[usize],
        occurrences: &[&[(u32, u32)]],
        terms: &[T],
    ) -> bool {
        debug_assert_eq!(line_starts.len(), occurrences.len());
        self.break_token = None;
        self.positioned = false;
        let ctx = self.context_words;
        let last_line = occurrences.iter().rposition(|o| !o.is_empty());
        // a window's context is counted in words, not positions (a line's next
        // part starts far on, `LINE_PART_GAP`): the scan stops `ctx + 2` words
        // past the last occurrence, as `tokenize_through_window`
        let last = last_line.map(|k| occurrences[k].last().unwrap().0 as usize);
        let mut after = 0usize;
        let token_terms = &mut self.token_terms;
        token_terms.clear();
        let mut bad = false;
        let (mut k, mut ptr, mut seen) = (0usize, 0usize, 0u64);
        let mut base: Option<usize> = None;
        let tt = &mut self.text_tokens;
        let word = &mut self.word;
        let keep = tt.keeps_marks();
        tt.tokenize_light(text, |tok| {
            while k + 1 < line_starts.len() && tok.raw_start >= line_starts[k + 1] {
                if !close_rest(occurrences[k], &mut ptr, &mut seen) {
                    bad = true;
                    token_terms.push(NO_TERM);
                    return false;
                }
                k += 1;
                ptr = 0;
                seen = 0;
                base = None;
            }
            let local = tok.position - *base.get_or_insert(tok.position);
            let o = occurrences[k];
            while ptr < o.len() && (o[ptr].0 as usize) < local {
                if !close_group(o, &mut ptr, &mut seen) || (ptr < o.len() && (o[ptr].0 as usize) < local) {
                    bad = true; // an occurrence no word matched
                    token_terms.push(NO_TERM);
                    return false;
                }
            }
            let mut id = NO_TERM;
            let mut j = ptr;
            if j < o.len() && o[j].0 as usize == local {
                // the word, only where a matched term sits
                if !word_of(text, tok, keep, word) {
                    bad = true;
                    token_terms.push(NO_TERM);
                    return false;
                }
            }
            while j < o.len() && o[j].0 as usize == local {
                if terms[o[j].1 as usize].as_ref() == word.as_str() {
                    id = o[j].1;
                    seen |= 1u64 << (j - ptr).min(63);
                    break;
                }
                j += 1;
            }
            token_terms.push(id);
            if Some(k) == last_line && last.is_some_and(|l| local > l) {
                after += 1;
            }
            after < ctx.saturating_add(2)
        });
        if bad || !close_rest(occurrences.get(k).copied().unwrap_or(&[]), &mut ptr, &mut seen) {
            return false;
        }
        // lines the scan did not reach must hold no occurrence
        if occurrences.iter().skip(k + 1).any(|o| !o.is_empty()) {
            return false;
        }
        self.positioned = true;
        true
    }

    /// Loads a line's matched words straight from the index positions, with
    /// no text: `occurrences` are the line's sorted `(position, term id)`
    /// pairs (as for [`tokenize_positioned`](Self::tokenize_positioned)),
    /// each one a token at its position. The `*_mapped` locate calls then
    /// decide the match and its tightest window exactly as on the text
    /// (only matched words can bound a window; a window's span is read in
    /// word positions, see [`set_word_span`](Self::set_word_span)); the
    /// descriptor's offsets are word positions, not text offsets.
    pub fn tokenize_occurrences(&mut self, occurrences: &[(u32, u32)]) {
        self.break_token = None;
        self.text_tokens.load_positions(occurrences.iter().map(|o| o.0 as usize));
        self.token_terms.clear();
        self.token_terms.extend(occurrences.iter().map(|o| o.1));
        self.positioned = true;
    }

    /// [`tokenize_occurrences`](Self::tokenize_occurrences) for two lines
    /// joined at a line break: `occurrences` are the joined lines' sorted
    /// `(position, term id)` pairs (the next line's positions shifted past
    /// the first line's words), `break_position` the next line's first
    /// position. Until the next tokenize call every window the locate calls
    /// find must cross the break, as after [`tokenize_pair`](Self::tokenize_pair)
    /// (cross-line matching decided from the index positions, issue #21).
    pub fn tokenize_occurrences_across(&mut self, occurrences: &[(u32, u32)], break_position: usize) {
        self.tokenize_occurrences(occurrences);
        self.break_token = Some(occurrences.partition_point(|o| (o.0 as usize) < break_position));
    }

    /// Tokenizes two consecutive lines joined as `left + "\n" + right`
    /// (see [`TextTokens::tokenize_pair`]) for a cross-line locate: until
    /// the next [`tokenize`](Self::tokenize), every window the locate calls
    /// find must cross the break (at least one matched token on each line),
    /// and offsets are UTF-16 units into the joined text. Returns the UTF-16
    /// offset of the break.
    pub fn tokenize_pair(&mut self, left: &str, right: &str) -> usize {
        self.positioned = false;
        let split = self.text_tokens.tokenize_pair(left, right);
        self.break_token = Some(split);
        self.break_utf16 = left.encode_utf16().count();
        self.break_utf16
    }

    /// [`tokenize_pair`](Self::tokenize_pair) right after
    /// [`tokenize`](Self::tokenize)`(left)`: `left`'s tokens are kept and only
    /// `right` is scanned (issue #55 item 68).
    pub(crate) fn tokenize_pair_after_left(&mut self, left: &str, right: &str) -> usize {
        debug_assert!(!self.positioned && self.break_token.is_none());
        // the whole of `left`'s UTF-16 length, before `right` is joined
        self.break_utf16 = self.text_tokens.raw_utf16_len();
        let split = self.text_tokens.tokenize_pair_after_left(left, right);
        self.break_token = Some(split);
        self.break_utf16
    }

    /// The break's UTF-16 offset after [`tokenize_pair`](Self::tokenize_pair);
    /// None after [`tokenize`](Self::tokenize).
    pub fn break_utf16(&self) -> Option<usize> {
        self.break_token.map(|_| self.break_utf16)
    }

    /// [`locate`](Self::locate) over the text last passed to
    /// [`tokenize`](Self::tokenize).
    pub fn locate_tokenized(
        &mut self,
        prepared: &PreparedQueryGroups,
        require_ordered: bool,
        original_group_count: usize,
    ) -> SnippetDescriptor<'_> {
        self.locate_tokenized_mapped(prepared, &[], require_ordered, original_group_count)
    }

    /// [`locate_tokenized`](Self::locate_tokenized) that also reads a text
    /// tokenized by [`tokenize_positioned`](Self::tokenize_positioned):
    /// `term_map[id]` is the ordinal in `prepared` of term id `id` (or
    /// `u32::MAX`). The map is ignored after [`tokenize`](Self::tokenize).
    pub fn locate_tokenized_mapped(
        &mut self,
        prepared: &PreparedQueryGroups,
        term_map: &[u32],
        require_ordered: bool,
        original_group_count: usize,
    ) -> SnippetDescriptor<'_> {
        self.locate_tokenized_within(prepared, term_map, require_ordered, original_group_count, usize::MAX)
    }

    /// [`locate_tokenized_mapped`](Self::locate_tokenized_mapped) for a
    /// caller that keeps only hits whose `word_distance` is at most
    /// `max_word_distance` (FtsLib's filter; `usize::MAX` = none): the marks
    /// are then only the tokens of covering windows inside the snippet
    /// that keep that distance (issue #4). Partial matching
    /// (`min_groups`) marks every query term in the snippet, as before.
    pub fn locate_tokenized_within(
        &mut self,
        prepared: &PreparedQueryGroups,
        term_map: &[u32],
        require_ordered: bool,
        original_group_count: usize,
        max_word_distance: usize,
    ) -> SnippetDescriptor<'_> {
        self.locate_within(prepared, term_map, require_ordered, original_group_count, max_word_distance, false)
    }

    /// [`locate_tokenized_within`](Self::locate_tokenized_within) for a
    /// caller that drops a text with no window within the distance (or no
    /// ordered one): such a text is [`SnippetDescriptor::NO_MATCH`] after its
    /// first failed scan, with no second scan for the tightest window
    /// overall and no window or marks built (issue #55 item 67). A passing
    /// text gets the same descriptor.
    pub(crate) fn locate_tokenized_passing(
        &mut self,
        prepared: &PreparedQueryGroups,
        term_map: &[u32],
        require_ordered: bool,
        original_group_count: usize,
        max_word_distance: usize,
    ) -> SnippetDescriptor<'_> {
        self.locate_within(prepared, term_map, require_ordered, original_group_count, max_word_distance, true)
    }

    fn locate_within(
        &mut self,
        prepared: &PreparedQueryGroups,
        term_map: &[u32],
        require_ordered: bool,
        original_group_count: usize,
        max_word_distance: usize,
        drop_failing: bool,
    ) -> SnippetDescriptor<'_> {
        if prepared.is_empty() {
            return SnippetDescriptor::NO_MATCH;
        }

        let SnippetWindowLocator {
            context_words,
            text_tokens,
            ordinals,
            group_count,
            mark_ranges,
            min_groups,
            break_token,
            token_terms,
            positioned,
            marks,
            match_mode,
            word_span,
            last_window,
            forced_window,
            window,
            ..
        } = self;
        let brk = *break_token;
        let forced = forced_window.take();
        *last_window = None;
        window.terms.clear();
        let tokens = text_tokens.tokens();
        if tokens.is_empty() {
            return SnippetDescriptor::NO_MATCH;
        }
        let raw_len = text_tokens.raw_utf16_len();

        fill_ordinals(ordinals, text_tokens, prepared, positioned.then_some((&token_terms[..], term_map)));
        let ordinals = &ordinals[..];
        // A forced window (word positions): the window rules run on its
        // tokens only, so the same token at a shared position is chosen.
        let (sub, off, brk_s) = match forced {
            Some(w) => match forced_range(tokens, ordinals, w) {
                Some((a, b)) => ((&tokens[a..=b], &ordinals[a..=b]), a, None),
                None => return SnippetDescriptor::NO_MATCH,
            },
            None => ((tokens, ordinals), 0, brk),
        };
        let shift = |w: (usize, usize, usize)| (w.0 + off, w.1 + off, w.2);

        let all_groups = prepared.group_count();
        let partial = *min_groups > 0 && *min_groups < all_groups;
        let required = if partial { *min_groups } else { all_groups };
        // In order (FtsLib's "in order" option): the best window is the
        // tightest ORDERED covering window and the marks the tokens of ordered
        // occurrences; the order check is this window's existence. Order off:
        // unchanged.
        let ordered = !partial && require_ordered && all_groups > 1;
        // WordDistance = extra words between matched slots (0 = all
        // consecutive). original_group_count overrides so skipped wildcards
        // still count as a slot.
        let denominator = if partial {
            required
        } else if original_group_count > 0 {
            original_group_count
        } else {
            all_groups
        };
        let max_span = max_word_distance.saturating_add(denominator - 1);
        // With a word distance a line passes when ANY occurrence set is within
        // it (FtsLib, same change): the window is the tightest among the sets
        // within the distance (same tie rule), and only when none is within it
        // the tightest overall (the caller then drops it).
        let pos_limit = if max_word_distance == usize::MAX { usize::MAX } else { max_span };
        // among equally tight windows (in words) the one nearest to the typed query
        let pick = *word_span && window.on && prepared.has_typed();
        let ordered_best = if ordered {
            ordered_cover_window(sub.0, sub.1, prepared, brk_s, marks, *word_span, pos_limit, &mut window.ties(pick))
                .or_else(|| {
                    if pos_limit == usize::MAX || drop_failing {
                        None
                    } else {
                        ordered_cover_window(sub.0, sub.1, prepared, brk_s, marks, *word_span, usize::MAX, &mut window.ties(pick))
                    }
                })
                .map(|w| pick_window(sub.0, sub.1, prepared, Some(&MarkRule::OrderedCover { max_span }), brk_s, marks, window, w))
                .map(shift)
        } else {
            None
        };
        // no ordered window: not a match (the caller drops it)
        if drop_failing && ordered && ordered_best.is_none() {
            return SnippetDescriptor::NO_MATCH;
        }
        let (i_left, i_right, score) = match ordered_best {
            Some(w) => w,
            None => {
                let mut w = find_window(sub.0, sub.1, prepared, group_count, required, brk_s, *word_span, pos_limit, &mut window.ties(pick));
                if w.2 == usize::MAX && pos_limit != usize::MAX && !drop_failing {
                    w = find_window(sub.0, sub.1, prepared, group_count, required, brk_s, *word_span, usize::MAX, &mut window.ties(pick));
                }
                if w.2 == usize::MAX {
                    return SnippetDescriptor::NO_MATCH;
                }
                shift(pick_window(sub.0, sub.1, prepared, None, brk_s, marks, window, w))
            }
        };
        *last_window = Some((tokens[i_left].position, tokens[i_right].position));
        if window.on {
            let rule = ordered_best.is_some().then_some(MarkRule::OrderedCover { max_span });
            window.keep_terms(tokens, ordinals, prepared, rule.as_ref(), brk, marks, (i_left, i_right));
        }
        // Words between the ends, by position (a paired reading's second
        // reading shares its first reading's position).
        let word_dist = (tokens[i_right].position - tokens[i_left].position).saturating_sub(denominator - 1);

        let is_match = !ordered || ordered_best.is_some();

        if *match_mode == MatchMode::AllMatches && is_match {
            // every full occurrence in the text, by the best window's own
            // rule (issue #4): the whole text is the window
            let last = tokens.len() - 1;
            let masked = !partial
                && (max_word_distance != usize::MAX || ordered_best.is_some())
                && occurrence_marks(
                    tokens,
                    ordinals,
                    prepared,
                    &if ordered_best.is_some() { MarkRule::OrderedCover { max_span } } else { MarkRule::Cover { max_span } },
                    (0, last),
                    (i_left, i_right),
                    brk,
                    marks,
                );
            collect_mark_ranges(tokens, ordinals, 0, raw_len, mark_ranges, masked.then_some((&marks.mask[..], 0)));
            return SnippetDescriptor {
                is_match,
                score,
                word_distance: word_dist,
                window_word_count: tokens.len(),
                snap_start: 0,
                snap_end: raw_len,
                leading_ellipsis: false,
                trailing_ellipsis: false,
                mark_ranges,
                window_terms: &window.terms,
            };
        }

        let (snap_start, snap_end, s_idx, e_idx) =
            expand_window(tokens, raw_len, i_left, i_right, *context_words);

        // Visible words actually inside the window: lets the host detect a
        // "short" snippet for free (it may then re-locate over a longer text).
        let window_words = e_idx - s_idx + 1;

        // Marks: the tokens of full occurrences (issue #4). Without a
        // distance every term token in the snippet is in a covering window
        // (crossing the break too, when the best one does), so only a
        // distance narrows them; partial matching marks every term.
        let masked = !partial
            && (max_word_distance != usize::MAX || ordered_best.is_some())
            && occurrence_marks(
                tokens,
                ordinals,
                prepared,
                &if ordered_best.is_some() { MarkRule::OrderedCover { max_span } } else { MarkRule::Cover { max_span } },
                (s_idx, e_idx),
                (i_left, i_right),
                brk,
                marks,
            );
        collect_mark_ranges(tokens, ordinals, snap_start, snap_end, mark_ranges, masked.then_some((&marks.mask[..], s_idx)));

        SnippetDescriptor {
            is_match,
            score,
            word_distance: word_dist,
            window_word_count: window_words,
            snap_start,
            snap_end,
            leading_ellipsis: snap_start > 0,
            trailing_ellipsis: snap_end < raw_len,
            mark_ranges,
            window_terms: &window.terms,
        }
    }

    /// Otzaria's word proximity over the text last passed to
    /// [`tokenize`](Self::tokenize): a match only when every group sits
    /// where `proximity` allows (see [`Proximity`]). Reuses the per-token
    /// term ordinals (one hash probe per token, as `locate_tokenized`) and
    /// runs one sweep: ordered = one pass per group with a sliding maximum,
    /// any order = one two-pointer pass (a bipartite matching only when a
    /// token fills several groups). `word_distance` = words between the
    /// matched slots of the located window. Ignores `min_groups`.
    pub fn locate_proximity_tokenized(
        &mut self,
        prepared: &PreparedQueryGroups,
        proximity: &Proximity,
    ) -> SnippetDescriptor<'_> {
        self.locate_proximity_tokenized_mapped(prepared, &[], proximity)
    }

    /// [`locate_proximity_tokenized`](Self::locate_proximity_tokenized)
    /// with a term map (see [`locate_tokenized_mapped`](Self::locate_tokenized_mapped)).
    pub fn locate_proximity_tokenized_mapped(
        &mut self,
        prepared: &PreparedQueryGroups,
        term_map: &[u32],
        proximity: &Proximity,
    ) -> SnippetDescriptor<'_> {
        if prepared.is_empty() {
            return SnippetDescriptor::NO_MATCH;
        }
        let SnippetWindowLocator {
            context_words,
            text_tokens,
            ordinals,
            mark_ranges,
            proximity: scratch,
            break_token,
            token_terms,
            positioned,
            marks,
            match_mode,
            word_span,
            last_window,
            forced_window,
            window,
            ..
        } = self;
        let brk = *break_token;
        let forced = forced_window.take();
        *last_window = None;
        window.terms.clear();
        let tokens = text_tokens.tokens();
        if tokens.is_empty() {
            return SnippetDescriptor::NO_MATCH;
        }
        let raw_len = text_tokens.raw_utf16_len();
        fill_ordinals(ordinals, text_tokens, prepared, positioned.then_some((&token_terms[..], term_map)));
        let ordinals = &ordinals[..];
        let k = prepared.group_count();
        let (sub, off, brk_s) = match forced {
            Some(w) => match forced_range(tokens, ordinals, w) {
                Some((a, b)) => ((&tokens[a..=b], &ordinals[a..=b]), a, None),
                None => return SnippetDescriptor::NO_MATCH,
            },
            None => ((tokens, ordinals), 0, brk),
        };
        // The rule of the marks: only the tokens of full occurrences (issue #4).
        let rule = match proximity {
            Proximity::Ordered { gaps } => MarkRule::Ordered(gaps),
            Proximity::AnyOrder { max_span } => MarkRule::AnyOrder(*max_span as usize),
        };
        let pick = *word_span && window.on && prepared.has_typed();
        let found = match proximity {
            Proximity::Ordered { gaps } => {
                ordered_window(sub.0, sub.1, prepared, gaps, brk_s, scratch, *word_span, &mut window.ties(pick))
            }
            Proximity::AnyOrder { max_span } => {
                any_order_window(sub.0, sub.1, prepared, *max_span as usize, brk_s, scratch, *word_span, &mut window.ties(pick))
            }
        }
        .map(|w| pick_window(sub.0, sub.1, prepared, Some(&rule), brk_s, marks, window, w))
        .map(|w| (w.0 + off, w.1 + off, w.2));
        let Some((i_left, i_right, score)) = found else {
            return SnippetDescriptor::NO_MATCH;
        };
        *last_window = Some((tokens[i_left].position, tokens[i_right].position));
        if window.on {
            window.keep_terms(tokens, ordinals, prepared, Some(&rule), brk, marks, (i_left, i_right));
        }
        if *match_mode == MatchMode::AllMatches {
            // every full occurrence in the text (issue #4 rule, whole text)
            let last = tokens.len() - 1;
            let masked = occurrence_marks(tokens, ordinals, prepared, &rule, (0, last), (i_left, i_right), brk, marks);
            collect_mark_ranges(tokens, ordinals, 0, raw_len, mark_ranges, masked.then_some((&marks.mask[..], 0)));
            return SnippetDescriptor {
                is_match: true,
                score,
                word_distance: (tokens[i_right].position - tokens[i_left].position).saturating_sub(k.saturating_sub(1)),
                window_word_count: tokens.len(),
                snap_start: 0,
                snap_end: raw_len,
                leading_ellipsis: false,
                trailing_ellipsis: false,
                mark_ranges,
                window_terms: &window.terms,
            };
        }
        let (snap_start, snap_end, s_idx, e_idx) =
            expand_window(tokens, raw_len, i_left, i_right, *context_words);
        let masked = occurrence_marks(tokens, ordinals, prepared, &rule, (s_idx, e_idx), (i_left, i_right), brk, marks);
        collect_mark_ranges(tokens, ordinals, snap_start, snap_end, mark_ranges, masked.then_some((&marks.mask[..], s_idx)));
        SnippetDescriptor {
            is_match: true,
            score,
            word_distance: (tokens[i_right].position - tokens[i_left].position).saturating_sub(k.saturating_sub(1)),
            window_word_count: e_idx - s_idx + 1,
            snap_start,
            snap_end,
            leading_ellipsis: snap_start > 0,
            trailing_ellipsis: snap_end < raw_len,
            mark_ranges,
            window_terms: &window.terms,
        }
    }

    /// The per-side context this locator expands by.
    pub fn context_words(&self) -> usize {
        self.context_words
    }
}

/// A forced best window (see `force_window_positions`) as the token range
/// `a..=b` holding every token at word positions `left..=right`. None when
/// the text holds no matched token at either end position.
fn forced_range(tokens: &[TextToken], ordinals: &[u32], (left, right): (usize, usize)) -> Option<(usize, usize)> {
    let matched = |t: usize, p: usize| tokens[t].position == p && ordinals[t] != NO_TERM;
    let a = tokens.partition_point(|t| t.position < left);
    let b = tokens.partition_point(|t| t.position <= right);
    if a >= b || !(a..b).any(|t| matched(t, left)) || !(a..b).any(|t| matched(t, right)) {
        return None;
    }
    Some((a, b - 1))
}

/// A window's span for picking the tightest one: UTF-16 units from its
/// first token's start to its last token's end (FtsLib's rule), or, with
/// `word` (an index with positions, issue #21), word positions from its
/// first to its last token. Ties keep the earliest window, or with `word`
/// the one [`pick_window`] chooses.
#[inline]
fn span_of(tokens: &[TextToken], l: usize, r: usize, word: bool) -> usize {
    if word {
        tokens[r].position - tokens[l].position
    } else {
        tokens[r].utf16_end - tokens[l].utf16_start
    }
}

// ── Equally tight windows, and the best window's words ────────────────

/// The locator's scratch for the best window's own words.
#[derive(Default)]
struct WindowScratch {
    /// See [`SnippetWindowLocator::set_window_terms`].
    on: bool,
    /// The windows (token indices) as tight as the best one, in text order.
    ties: Vec<(usize, usize)>,
    /// Token indices of one window's matched words.
    words: Vec<usize>,
    /// See [`SnippetWindowLocator::last_window_terms`].
    terms: Vec<u32>,
}

impl WindowScratch {
    /// The list a window search fills when `pick` (else none is kept).
    fn ties(&mut self, pick: bool) -> Option<&mut Vec<(usize, usize)>> {
        self.ties.clear();
        pick.then_some(&mut self.ties)
    }

    /// Keeps the terms of the best window `best`.
    #[allow(clippy::too_many_arguments)]
    fn keep_terms(
        &mut self,
        tokens: &[TextToken],
        ordinals: &[u32],
        prepared: &PreparedQueryGroups,
        rule: Option<&MarkRule<'_>>,
        brk: Option<usize>,
        marks: &mut MarkScratch,
        best: (usize, usize),
    ) {
        window_words(tokens, ordinals, prepared, rule, brk, marks, best, &mut self.words);
        self.terms.clear();
        self.terms.extend(self.words.iter().map(|&t| ordinals[t]));
    }
}

/// Offers the window `(l, r)` of `span` to a search that keeps the tightest,
/// the first of equal ones; `ties`: every window as tight as the best, one
/// per pair of end positions.
#[inline(always)]
fn offer(
    best: &mut (usize, usize, usize),
    ties: &mut Option<&mut Vec<(usize, usize)>>,
    tokens: &[TextToken],
    (l, r, span): (usize, usize, usize),
) {
    if span > best.2 || span == usize::MAX {
        return;
    }
    if span < best.2 {
        *best = (l, r, span);
        if let Some(ties) = ties {
            ties.clear();
            ties.push((l, r));
        }
    } else if let Some(ties) = ties {
        let ends = |(l, r): (usize, usize)| (tokens[l].position, tokens[r].position);
        if ties.last().is_none_or(|&w| ends(w) != ends((l, r))) {
            ties.push((l, r));
        }
    }
}

/// The best of the equally tight windows a search left in `window.ties`
/// (`best` when it kept none or one): first one with the typed words in query
/// order, then one of typed words only, then the earliest. KitveiHakodesh's
/// rule (its `SnippetWindowLocator.CollectWindowTerms`). Only the tied
/// windows' own words are read, and only until one is both.
#[allow(clippy::too_many_arguments)]
fn pick_window(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    rule: Option<&MarkRule<'_>>,
    brk: Option<usize>,
    marks: &mut MarkScratch,
    window: &mut WindowScratch,
    best: (usize, usize, usize),
) -> (usize, usize, usize) {
    let WindowScratch { ties, words, .. } = window;
    if ties.len() < 2 {
        return best;
    }
    let (mut chosen, mut least) = ((best.0, best.1), u8::MAX);
    for &w in ties.iter() {
        window_words(tokens, ordinals, prepared, rule, brk, marks, w, words);
        let penalty = window_penalty(tokens, ordinals, prepared, words);
        if penalty < least {
            (chosen, least) = (w, penalty);
            if penalty == 0 {
                break;
            }
        }
    }
    (chosen.0, chosen.1, best.2)
}

/// 0 = `words` are typed words in query order; +1 with a word that is not a
/// typed one (an expansion's); +2 when the typed words there do not occur in
/// query order (as a subsequence). The words of one position (a paired
/// reading) have no order between them.
fn window_penalty(tokens: &[TextToken], ordinals: &[u32], prepared: &PreparedQueryGroups, words: &[usize]) -> u8 {
    let typed = |t: usize| prepared.typed_group(ordinals[t] as usize);
    let mut inexact = 0;
    let mut left = 0u32; // bit g: a typed word of group g (g < 32) still to meet
    for &t in words {
        match typed(t) {
            None => inexact = 1,
            Some(g) if g < 32 => left |= 1 << g,
            Some(_) => {}
        }
    }
    for at in words.chunk_by(|&a, &b| tokens[a].position == tokens[b].position) {
        while left != 0 && at.iter().any(|&t| typed(t) == Some(left.trailing_zeros() as usize)) {
            left &= left - 1; // the next one in order
        }
    }
    inexact + if left != 0 { 2 } else { 0 }
}

/// The token indices of the matched words of window `(l, r)` into `out`:
/// every reading at its positions, by position then term ordinal, each term
/// once a position (so the text and the index positions give the same list);
/// with a `rule`, only the words of its full occurrences.
#[allow(clippy::too_many_arguments)]
fn window_words(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    rule: Option<&MarkRule<'_>>,
    brk: Option<usize>,
    marks: &mut MarkScratch,
    (mut l, mut r): (usize, usize),
    out: &mut Vec<usize>,
) {
    while l > 0 && tokens[l - 1].position == tokens[l].position {
        l -= 1;
    }
    while r + 1 < tokens.len() && tokens[r + 1].position == tokens[r].position {
        r += 1;
    }
    let masked = rule.is_some_and(|rule| occurrence_marks(tokens, ordinals, prepared, rule, (l, r), (l, r), brk, marks));
    out.clear();
    out.extend((l..=r).filter(|&t| ordinals[t] != NO_TERM && (!masked || marks.mask[t - l])));
    let key = |t: usize| (tokens[t].position, ordinals[t]);
    out.sort_unstable_by_key(|&t| key(t));
    out.dedup_by(|a, b| key(*a) == key(*b));
}

// ── Window finding ────────────────────────────────────────────────────
// Returns (i_left, i_right, score): token indices, not raw positions.

/// `required`: distinct groups a window must cover (the group count, or
/// fewer for partial matching). `brk` (cross-line): the windows must cross
/// the break at that token: a term token on each side. For each right end
/// on the next line, the tightest such window starts at the latest
/// covering left end if that is before the break, else at the first
/// line's last term token (a covering window stays covering when widened).
fn find_window(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    group_count: &mut Vec<usize>,
    required: usize,
    brk: Option<usize>,
    word: bool,
    max_pos_span: usize,
    ties: &mut Option<&mut Vec<(usize, usize)>>,
) -> (usize, usize, usize) {
    // Only windows within the position limit (word distance) compete.
    let within = |l: usize, r: usize| tokens[r].position - tokens[l].position <= max_pos_span;
    let all_groups = prepared.group_count();
    if group_count.len() < all_groups {
        group_count.resize(all_groups * 2, 0);
    }
    group_count[..all_groups].fill(0);

    let mut covered = 0usize;
    let mut best = (usize::MAX, usize::MAX, usize::MAX);
    let mut l = 0usize;
    let last_left_term = match brk {
        Some(b) => match (0..b.min(tokens.len())).rev().find(|&t| ordinals[t] != NO_TERM) {
            Some(t) => Some(t),
            None => return best,
        },
        None => None,
    };

    for r in 0..tokens.len() {
        if ordinals[r] != NO_TERM {
            for &rg in prepared.groups_at(ordinals[r] as usize) {
                group_count[rg] += 1;
                if group_count[rg] == 1 {
                    covered += 1;
                }
            }
        }

        // `>=`: with partial matching one token may belong to several groups
        // and push `covered` past `required` in one step.
        while covered >= required {
            // Score in raw chars (used only for picking the tightest window).
            let span = span_of(tokens, l, r, word);
            if brk.is_none() && span <= best.2 && within(l, r) {
                offer(&mut best, ties, tokens, (l, r, span));
            }
            if ordinals[l] != NO_TERM {
                for &lg in prepared.groups_at(ordinals[l] as usize) {
                    group_count[lg] -= 1;
                    if group_count[lg] == 0 {
                        covered -= 1;
                    }
                }
            }
            l += 1;
        }
        // Cross-line: the last left end removed (l - 1, a term token) was
        // the latest covering one for this right end.
        if let (Some(b), Some(last)) = (brk, last_left_term) {
            if r >= b && ordinals[r] != NO_TERM && l > 0 {
                let x = if l - 1 < b { l - 1 } else { last };
                let span = span_of(tokens, x, r, word);
                if span <= best.2 && within(x, r) {
                    offer(&mut best, ties, tokens, (x, r, span));
                }
            }
        }
    }

    best
}

// ── Proximity windows ─────────────────────────────────────────────────

/// A token's normalized word, scanned from its own span (see
/// [`TextTokens::word_at`]); false when the span is not one word.
fn word_of(text: &str, token: &TextToken, keep_marks: bool, out: &mut String) -> bool {
    out.clear();
    // plain Hebrew letters (the common word): the word is the span itself
    let raw = &text.as_bytes()[token.raw_start..token.raw_end];
    if raw.len() % 2 == 0 && raw.chunks_exact(2).all(|c| c[0] == 0xD7 && (0x90..=0xAA).contains(&c[1])) {
        out.push_str(&text[token.raw_start..token.raw_end]);
        return true;
    }
    let mut words = 0;
    crate::tokenizer::html_tokenizer::scan_with(&text[token.raw_start..token.raw_end], keep_marks, |w, _| {
        words += 1;
        if words == 1 {
            out.push_str(w);
        }
    });
    words == 1
}

/// Closes the occurrence group at `ptr` (one position): every occurrence
/// there must have met its word (`seen`, one bit per occurrence).
fn close_group(o: &[(u32, u32)], ptr: &mut usize, seen: &mut u64) -> bool {
    let at = o[*ptr].0;
    let mut n = 0;
    while *ptr < o.len() && o[*ptr].0 == at {
        if n >= 64 || *seen & (1u64 << n) == 0 {
            return false;
        }
        *ptr += 1;
        n += 1;
    }
    *seen = 0;
    true
}

/// Closes the group at `ptr` (if any) and demands no occurrence after it.
fn close_rest(o: &[(u32, u32)], ptr: &mut usize, seen: &mut u64) -> bool {
    *ptr >= o.len() || (close_group(o, ptr, seen) && *ptr == o.len())
}

/// Each token's ordinal in `prepared`: hashed from its normalized text, or
/// (`positioned`: token term ids and the term map) read off the ids.
fn fill_ordinals(
    ordinals: &mut Vec<u32>,
    text_tokens: &TextTokens,
    prepared: &PreparedQueryGroups,
    positioned: Option<(&[u32], &[u32])>,
) {
    ordinals.clear();
    match positioned {
        Some((ids, map)) => ordinals.extend(
            ids.iter()
                .map(|&i| if i == NO_TERM { NO_TERM } else { map.get(i as usize).copied().unwrap_or(NO_TERM) }),
        ),
        None => ordinals.extend(
            text_tokens
                .tokens()
                .iter()
                .map(|t| prepared.get(text_tokens.norm_of(t)).map_or(NO_TERM, |p| p.ordinal as u32)),
        ),
    }
}

fn in_group(ordinals: &[u32], prepared: &PreparedQueryGroups, t: usize, g: usize) -> bool {
    ordinals[t] != NO_TERM && prepared.groups_at(ordinals[t] as usize).contains(&g)
}

/// Ordered proximity: the tightest (i_left, i_right, char span) chain
/// `p0 < p1 < ...` with `p[i+1] - p[i] - 1 <= gaps[i]`. Per group, every
/// token where a valid chain can end keeps its LATEST start (the tightest
/// chain ending there); a sliding maximum over the previous group's ends
/// within `gap + 1` tokens gives it in one pass. None without a chain.
fn ordered_window(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    gaps: &[u32],
    brk: Option<usize>,
    scratch: &mut ProximityScratch,
    word: bool,
    ties: &mut Option<&mut Vec<(usize, usize)>>,
) -> Option<(usize, usize, usize)> {
    let k = prepared.group_count();
    let ProximityScratch { chain, next, deque, .. } = scratch;
    chain.clear();
    // Cross-line (`brk`): a chain starts on the first line and ends on the next.
    let starts = brk.unwrap_or(usize::MAX).min(tokens.len());
    chain.extend((0..starts).filter(|&t| in_group(ordinals, prepared, t, 0)).map(|t| (t, t)));
    for g in 1..k {
        if chain.is_empty() {
            return None;
        }
        let reach = (*gaps.get(g - 1)? as usize).saturating_add(1);
        next.clear();
        deque.clear();
        let mut j = 0;
        for t in 0..tokens.len() {
            if !in_group(ordinals, prepared, t, g) {
                continue;
            }
            while j < chain.len() && tokens[chain[j].0].position < tokens[t].position {
                let e = chain[j];
                while deque.back().is_some_and(|b| b.1 <= e.1) {
                    deque.pop_back();
                }
                deque.push_back(e);
                j += 1;
            }
            while deque.front().is_some_and(|f| tokens[f.0].position.saturating_add(reach) < tokens[t].position) {
                deque.pop_front();
            }
            if let Some(&(_, start)) = deque.front() {
                next.push((t, start));
            }
        }
        std::mem::swap(chain, next);
    }
    let mut best = (usize::MAX, usize::MAX, usize::MAX);
    for &(end, start) in chain.iter() {
        if brk.is_some_and(|b| end < b) {
            continue;
        }
        offer(&mut best, ties, tokens, (start, end, span_of(tokens, start, end, word)));
    }
    (best.2 != usize::MAX).then_some(best)
}

/// Any-order proximity: the tightest (i_left, i_right, char span) window of
/// at most `max_span` positions where every group gets its own token. One
/// two-pointer pass: for each right end the latest feasible left end (the
/// feasible lefts only move right). Feasibility is a group/token matching
/// kept up to date as tokens enter and leave the window: only freed groups
/// are re-augmented, never the whole matching.
fn any_order_window(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    max_span: usize,
    brk: Option<usize>,
    scratch: &mut ProximityScratch,
    word: bool,
    ties: &mut Option<&mut Vec<(usize, usize)>>,
) -> Option<(usize, usize, usize)> {
    let k = prepared.group_count();
    let groups_of = |t: usize| -> &[usize] {
        if ordinals[t] == NO_TERM {
            &[]
        } else {
            prepared.groups_at(ordinals[t] as usize)
        }
    };
    // positions never decrease along the tokens: compare each matched
    // token with the previous MATCHED one (an unmatched token may sit between)
    let shared = word && {
        let mut prev: Option<usize> = None;
        (0..tokens.len()).filter(|&t| ordinals[t] != NO_TERM).any(|t| {
            let same = prev == Some(tokens[t].position);
            prev = Some(tokens[t].position);
            same
        })
    };
    if !shared {
        return any_order_window_on(tokens, &groups_of, k, max_span, brk, scratch, word, ties);
    }
    // The word rule with a paired reading among the matched words (two
    // readings at one position): one position fills one group, as on the
    // index positions, so each position becomes one token holding the union
    // of its readings' groups (issue #21).
    let mut merged: Vec<TextToken> = Vec::new();
    let mut first: Vec<usize> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (t, tok) in tokens.iter().enumerate() {
        let gs = groups_of(t);
        if gs.is_empty() {
            continue;
        }
        if merged.last().is_some_and(|m: &TextToken| m.position == tok.position) {
            let g = groups.last_mut().unwrap();
            g.extend_from_slice(gs);
            g.sort_unstable();
            g.dedup();
        } else {
            merged.push(*tok);
            first.push(t);
            groups.push(gs.to_vec());
        }
    }
    let mbrk = brk.map(|b| first.partition_point(|&t| t < b));
    let (l, r, span) = any_order_window_on(&merged, &|t: usize| groups[t].as_slice(), k, max_span, mbrk, scratch, word, ties)?;
    if let Some(ties) = ties {
        ties.iter_mut().for_each(|w| *w = (first[w.0], first[w.1]));
    }
    Some((first[l], first[r], span))
}

/// [`any_order_window`] over tokens whose groups `groups_of` gives (empty:
/// not a matched word).
fn any_order_window_on<'g>(
    tokens: &[TextToken],
    groups_of: &dyn Fn(usize) -> &'g [usize],
    k: usize,
    max_span: usize,
    brk: Option<usize>,
    scratch: &mut ProximityScratch,
    word: bool,
    ties: &mut Option<&mut Vec<(usize, usize)>>,
) -> Option<(usize, usize, usize)> {
    // Cross-line (`brk`): a feasible window crosses the break when it holds
    // a term token on each line (k >= 2: a group can then move its token to
    // the other side of a matching without breaking it).
    let last_left_term = match brk {
        Some(b) => {
            if k < 2 {
                return None;
            }
            Some((0..b.min(tokens.len())).rev().find(|&t| !groups_of(t).is_empty())?)
        }
        None => None,
    };
    scratch.reset_any_order(tokens.len(), k);
    let mut w = WindowCounts::default();
    let mut best = (usize::MAX, usize::MAX, usize::MAX);
    let mut l = 0usize;
    for r in 0..tokens.len() {
        let gs = groups_of(r);
        if gs.is_empty() {
            continue; // a window never needs to end on a non-term token
        }
        scratch.add(r, gs, false, &mut w);
        while tokens[r].position - tokens[l].position > max_span {
            scratch.remove_front(l, groups_of(l), &mut w);
            l += 1;
        }
        if !scratch.complete(k, &mut w) {
            continue;
        }
        // Shrink from the left while the rest still gives every group a token.
        while l < r {
            let gs = groups_of(l);
            if gs.is_empty() {
                l += 1;
                continue;
            }
            if w.terms - 1 < k || gs.iter().any(|&g| scratch.coverage[g] == 1) {
                break;
            }
            scratch.remove_front(l, gs, &mut w);
            if scratch.complete(k, &mut w) {
                l += 1;
            } else {
                // put it back: the window was feasible with it
                scratch.add(l, gs, true, &mut w);
                let restored = scratch.complete(k, &mut w);
                debug_assert!(restored);
                break;
            }
        }
        let x = match (brk, last_left_term) {
            (Some(b), Some(last)) => {
                if r < b {
                    continue;
                }
                if l <= last {
                    l
                } else if tokens[r].position - tokens[last].position <= max_span {
                    last // widened back over the break: still feasible
                } else {
                    continue;
                }
            }
            _ => l,
        };
        offer(&mut best, ties, tokens, (x, r, span_of(tokens, x, r, word)));
    }
    (best.2 != usize::MAX).then_some(best)
}

const FREE: usize = usize::MAX;

/// FtsLib in order: the tightest (i_left, i_right, char span) window holding
/// one token per group in query order, the slots in strictly increasing
/// positions (a token in one slot), the earliest on a tie (every tied one
/// into `ties`). The two readings
/// of a paired reading share one position (one word slot) and never chain,
/// in both flavours and as Otzaria's positions: the rule reads positions
/// only, the same on the text and on the index positions. Per group the
/// latest chain start so far; a chain ending at a token of the last group
/// starts there. Cross-line (`brk`): the chain starts on the first line and
/// ends on the next. None without one. `word` only picks the span measure
/// (see [`span_of`]).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn ordered_cover_window(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    brk: Option<usize>,
    sc: &mut MarkScratch,
    word: bool,
    max_pos_span: usize,
    ties: &mut Option<&mut Vec<(usize, usize)>>,
) -> Option<(usize, usize, usize)> {
    let k = prepared.group_count();
    let MarkScratch { last, starts, ends: pending, .. } = sc;
    last.clear();
    last.resize(k, FREE);
    pending.clear();
    let mut at = usize::MAX; // the position whose chain starts are pending
    let mut best = (usize::MAX, usize::MAX, usize::MAX);
    for t in 0..tokens.len() {
        if ordinals[t] == NO_TERM {
            continue;
        }
        if tokens[t].position != at {
            // a new position: the previous one's starts take effect (a
            // paired reading's readings share one word slot and never
            // chain in order, in both flavours, as Otzaria's positions)
            for p in pending.chunks_exact(2) {
                let (g, v) = (p[0], p[1]);
                if last[g] == FREE || v > last[g] {
                    last[g] = v;
                }
            }
            pending.clear();
            at = tokens[t].position;
        }
        let gs = prepared.groups_at(ordinals[t] as usize);
        starts.clear();
        starts.extend(gs.iter().map(|&g| {
            if g == 0 {
                if brk.is_none_or(|b| t < b) { t } else { FREE }
            } else {
                last[g - 1]
            }
        }));
        for (&g, &v) in gs.iter().zip(starts.iter()) {
            if v == FREE {
                continue;
            }
            if g == k - 1 {
                if brk.is_none_or(|b| t >= b) {
                    if tokens[t].position - tokens[v].position <= max_pos_span {
                        offer(&mut best, ties, tokens, (v, t, span_of(tokens, v, t, word)));
                    }
                }
            } else {
                pending.extend([g, v]);
            }
        }
    }
    (best.2 != usize::MAX).then_some(best)
}

// ── Window expansion ──────────────────────────────────────────────────

/// Expands the match window (token indices i_left..=i_right) by
/// `context_words` tokens on each side, with the visible-char safety ceiling.
/// Returns raw positions (snap_start, snap_end) plus the token indices
/// (s_idx, e_idx) of the window bounds.
fn expand_window(
    tokens: &[TextToken],
    raw_len: usize,
    i_left: usize,
    i_right: usize,
    context_words: usize,
) -> (usize, usize, usize, usize) {
    if tokens.is_empty() {
        return (0, raw_len, 0, 0);
    }

    // Expand by word count on each side: exact, reads from the token list.
    let mut s_idx = i_left.saturating_sub(context_words);
    let mut e_idx = (i_right + context_words).min(tokens.len() - 1);

    // Safety ceiling: trim from the outside only when the expanded window
    // exceeds SAFETY_CEILING visible chars. Never trims past the match
    // boundaries (i_left..=i_right must stay inside).
    while s_idx < e_idx {
        let vis_start = tokens[s_idx].visible_start;
        let vis_end = tokens[e_idx].visible_start + tokens[e_idx].letters;
        if vis_end - vis_start <= SAFETY_CEILING {
            break;
        }
        let can_trim_left = s_idx < i_left;
        let can_trim_right = e_idx > i_right;
        if !can_trim_left && !can_trim_right {
            break; // match itself exceeds ceiling: show it anyway
        }
        let trim_left = if can_trim_left {
            tokens[s_idx + 1].visible_start - vis_start
        } else {
            usize::MAX
        };
        let trim_right = if can_trim_right {
            vis_end - (tokens[e_idx - 1].visible_start + tokens[e_idx - 1].letters)
        } else {
            usize::MAX
        };
        if trim_left <= trim_right {
            s_idx += 1;
        } else {
            e_idx -= 1;
        }
    }

    // snap_start: showing from the first token of the line → 0, so no
    // ellipsis is prepended and no leading tag/whitespace is skipped.
    // Mid-line → the first letter of the first context word.
    let snap_start = if s_idx == 0 {
        0
    } else {
        tokens[s_idx].utf16_start
    };

    // snap_end: RawEnd of the last context token (includes its trailing
    // separator) rather than the next token's start.
    let snap_end = if e_idx + 1 < tokens.len() {
        tokens[e_idx].utf16_end
    } else {
        raw_len
    };

    (snap_start, snap_end.min(raw_len), s_idx, e_idx)
}

// ── Mark ranges ───────────────────────────────────────────────────────

/// Records every query-term token inside [snap_start, snap_end) as a flat
/// (rawStart, rawLength, termOrdinal) triple, document order, the length
/// clipped to snap_end.
fn collect_mark_ranges(
    tokens: &[TextToken],
    ordinals: &[u32],
    snap_start: usize,
    snap_end: usize,
    mark_ranges: &mut Vec<usize>,
    occurrence: Option<(&[bool], usize)>,
) {
    mark_ranges.clear();
    for (t, (tok, &ordinal)) in tokens.iter().zip(ordinals).enumerate() {
        if tok.utf16_end <= snap_start {
            continue;
        }
        if tok.utf16_start >= snap_end {
            break;
        }
        if ordinal == NO_TERM {
            continue;
        }
        // only tokens of a full occurrence inside the window (issue #4)
        if let Some((mask, s)) = occurrence {
            if t < s || !mask.get(t - s).copied().unwrap_or(false) {
                continue;
            }
        }
        let tok_end = tok.utf16_end.min(snap_end);
        mark_ranges.push(tok.utf16_start);
        mark_ranges.push(tok_end - tok.utf16_start);
        mark_ranges.push(ordinal as usize);
    }
}

// ── Occurrence marks (issue #4) ───────────────────────────────────────

/// The rule a full occurrence follows, the locate's own.
#[derive(Clone, Copy)]
enum MarkRule<'a> {
    /// FtsLib: a token range covering every group whose ends are at most
    /// `max_span` positions apart (`max_word_distance + groups - 1`).
    Cover { max_span: usize },
    /// FtsLib in order: an ordered chain (one token per group, in query
    /// order, by token index) whose ends are at most `max_span` positions apart.
    OrderedCover { max_span: usize },
    /// Otzaria's ordered proximity (per-pair gaps).
    Ordered(&'a [u32]),
    /// Otzaria's any-order proximity.
    AnyOrder(usize),
}

/// Scratch for [`occurrence_marks`], reused across lines.
#[derive(Default)]
struct MarkScratch {
    /// Per token of the snippet window (index - s): in a full occurrence.
    mask: Vec<bool>,
    counts: Vec<usize>,
    /// Ordered: per (group, token) chain prefix / suffix reachability.
    fwd: Vec<bool>,
    bwd: Vec<bool>,
    /// In order: per group the latest chain start so far; per (group,
    /// token) the latest prefix start / earliest suffix end (`FREE` = none).
    last: Vec<usize>,
    starts: Vec<usize>,
    ends: Vec<usize>,
    /// Any order: group of each token, token of each group, visit stamps.
    owner: Vec<usize>,
    taken: Vec<usize>,
    stamp: Vec<u32>,
    generation: u32,
}

/// Marks in `scratch.mask` every term token of tokens `s..=e` that belongs
/// to a full occurrence of the query lying inside `s..=e` under `rule`
/// (cross-line, `brk`: an occurrence with a token on each line). False when
/// every term token qualifies anyway (no mask needed): the cheap check that
/// keeps the common hit free, all term tokens inside the best window
/// `best` and, for proximity, exactly one per group.
#[allow(clippy::too_many_arguments)]
fn occurrence_marks(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    rule: &MarkRule<'_>,
    (s, e): (usize, usize),
    best: (usize, usize),
    brk: Option<usize>,
    sc: &mut MarkScratch,
) -> bool {
    let k = prepared.group_count();
    let mut n_terms = 0usize;
    let mut outside = false;
    for t in s..=e {
        if ordinals[t] != NO_TERM {
            n_terms += 1;
            outside |= t < best.0 || t > best.1;
        }
    }
    if !outside && (matches!(rule, MarkRule::Cover { .. }) || n_terms == k) {
        // (in order: the best window is an ordered chain; with exactly k
        // term tokens every one of them is in it)
        return false;
    }
    let w = e - s + 1;
    sc.mask.clear();
    sc.mask.resize(w, false);
    let groups_of = |t: usize| -> &[usize] {
        if ordinals[t] == NO_TERM {
            &[]
        } else {
            prepared.groups_at(ordinals[t] as usize)
        }
    };
    let pos = |t: usize| tokens[t].position;
    // cross-line: the first line's last term token in the window
    let last_left = match brk {
        Some(b) => match (s..b.min(e + 1)).rev().find(|&t| ordinals[t] != NO_TERM) {
            Some(t) => Some(t),
            None => return true, // no crossing occurrence in the window
        },
        None => None,
    };
    // Any order with one group per token and no break: a window covering
    // every group IS an occurrence (its tokens are distinct), so the cheap
    // covering sweep decides it.
    let rule = match *rule {
        MarkRule::AnyOrder(m) if brk.is_none() && (s..=e).all(|t| groups_of(t).len() <= 1) => {
            MarkRule::Cover { max_span: m }
        }
        r => r,
    };
    match rule {
        MarkRule::Cover { max_span } => {
            // Per right end r (a term token): the covering windows [l', r]
            // are those with l' <= l - 1 (the latest covering left end);
            // their union within the span is [lo, r].
            sc.counts.clear();
            sc.counts.resize(k, 0);
            let (mut covered, mut l, mut lo, mut marked_to) = (0usize, s, s, s);
            for r in s..=e {
                for &g in groups_of(r) {
                    sc.counts[g] += 1;
                    covered += usize::from(sc.counts[g] == 1);
                }
                while covered >= k {
                    for &g in groups_of(l) {
                        sc.counts[g] -= 1;
                        covered -= usize::from(sc.counts[g] == 0);
                    }
                    l += 1;
                }
                if ordinals[r] == NO_TERM || l == s {
                    continue;
                }
                let mut x = l - 1;
                if let (Some(b), Some(last)) = (brk, last_left) {
                    if r < b {
                        continue;
                    }
                    x = x.min(last);
                }
                while pos(r) - pos(lo) > max_span {
                    lo += 1;
                }
                if lo <= x {
                    for t in lo.max(marked_to)..=r {
                        sc.mask[t - s] = true;
                    }
                    marked_to = r + 1;
                }
            }
        }
        MarkRule::OrderedCover { max_span } => ordered_cover_marks(tokens, ordinals, prepared, (s, e), brk, max_span, sc),
        MarkRule::Ordered(gaps) => {
            // A chain through t at slot g = a prefix chain ending at t and
            // a suffix chain starting at t.
            sc.fwd.clear();
            sc.fwd.resize(k * w, false);
            sc.bwd.clear();
            sc.bwd.resize(k * w, false);
            let in_g = |t: usize, g: usize| groups_of(t).contains(&g);
            let reach = |g: usize| gaps.get(g).map_or(0, |&x| (x as usize).saturating_add(1));
            for t in s..=e {
                if in_g(t, 0) && brk.is_none_or(|b| t < b) {
                    sc.fwd[t - s] = true;
                }
                if in_g(t, k - 1) && brk.is_none_or(|b| t >= b) {
                    sc.bwd[(k - 1) * w + t - s] = true;
                }
            }
            for g in 1..k {
                let (r, mut last, mut j) = (reach(g - 1), None::<usize>, s);
                for t in s..=e {
                    if !in_g(t, g) {
                        continue;
                    }
                    while j <= e && pos(j) < pos(t) {
                        if sc.fwd[(g - 1) * w + j - s] {
                            last = Some(pos(j));
                        }
                        j += 1;
                    }
                    if last.is_some_and(|p| pos(t) - p <= r) {
                        sc.fwd[g * w + t - s] = true;
                    }
                }
            }
            for g in (0..k.saturating_sub(1)).rev() {
                let (r, mut next, mut j) = (reach(g), None::<usize>, e + 1);
                for t in (s..=e).rev() {
                    if !in_g(t, g) {
                        continue;
                    }
                    while j > s && pos(j - 1) > pos(t) {
                        j -= 1;
                        if sc.bwd[(g + 1) * w + j - s] {
                            next = Some(pos(j));
                        }
                    }
                    if next.is_some_and(|p| p - pos(t) <= r) {
                        sc.bwd[g * w + t - s] = true;
                    }
                }
            }
            for t in s..=e {
                sc.mask[t - s] = (0..k).any(|g| sc.fwd[g * w + t - s] && sc.bwd[g * w + t - s]);
            }
        }
        MarkRule::AnyOrder(max_span) => {
            sc.owner.clear();
            sc.owner.resize(w, FREE);
            sc.taken.clear();
            sc.taken.resize(k, FREE);
            sc.stamp.clear();
            sc.stamp.resize(w, 0);
            for t in s..=e {
                if ordinals[t] == NO_TERM || sc.mask[t - s] {
                    continue;
                }
                // windows [a, hi] of at most max_span positions holding t
                'starts: for a in s..=t {
                    if ordinals[a] == NO_TERM || pos(t) - pos(a) > max_span {
                        continue;
                    }
                    let mut hi = t;
                    while hi < e && pos(hi + 1) - pos(a) <= max_span {
                        hi += 1;
                    }
                    for &gt in groups_of(t) {
                        let found = match brk {
                            None => any_order_match(groups_of, (a, hi), s, &[(t, gt)], k, sc),
                            // cross-line: also force a token on the other line
                            Some(b) => (a..=hi).filter(|&u| u != t && ((u < b) != (t < b))).any(|u| {
                                groups_of(u)
                                    .iter()
                                    .any(|&gu| gu != gt && any_order_match(groups_of, (a, hi), s, &[(t, gt), (u, gu)], k, sc))
                            }),
                        };
                        if found {
                            for g in 0..k {
                                sc.mask[sc.taken[g] - s] = true;
                            }
                            break 'starts;
                        }
                    }
                }
            }
        }
    }
    true
}

/// [`MarkRule::OrderedCover`] marks (see [`occurrence_marks`]); out of line so
/// the order-off paths keep their code layout.
#[inline(never)]
fn ordered_cover_marks(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    (s, e): (usize, usize),
    brk: Option<usize>,
    max_span: usize,
    sc: &mut MarkScratch,
) {
    let k = prepared.group_count();
    let w = e - s + 1;
    let groups_of = |t: usize| -> &[usize] {
        if ordinals[t] == NO_TERM {
            &[]
        } else {
            prepared.groups_at(ordinals[t] as usize)
        }
    };
    let pos = |t: usize| tokens[t].position;
    // t in slot g is in an occurrence when the latest prefix chain
    // start ending at t and the earliest suffix chain end starting
    // at t are at most max_span positions apart.
    let MarkScratch { last, starts, ends, mask, .. } = sc;
    starts.clear();
    starts.resize(k * w, FREE);
    ends.clear();
    ends.resize(k * w, FREE);
    last.clear();
    last.resize(k, FREE);
    // Slots read the previous group's state before the tokens of one
    // position update it: a token fills one slot of a chain, and a paired
    // reading's readings (one word slot, one position) never chain.
    let mut t = s;
    while t <= e {
        let run_end = (t..=e).find(|&u| pos(u) != pos(t)).unwrap_or(e + 1);
        for u in t..run_end {
            for &g in groups_of(u).iter() {
                let v = if g == 0 { if brk.is_none_or(|b| u < b) { u } else { FREE } } else { last[g - 1] };
                starts[g * w + u - s] = v;
            }
        }
        for u in t..run_end {
            for &g in groups_of(u).iter() {
                let v = starts[g * w + u - s];
                if v != FREE && (last[g] == FREE || v > last[g]) {
                    last[g] = v;
                }
            }
        }
        t = run_end;
    }
    last.fill(FREE);
    let mut t = e + 1;
    while t > s {
        let run_start = (s..t).rev().find(|&u| pos(u) != pos(t - 1)).map_or(s, |u| u + 1);
        for u in run_start..t {
            for &g in groups_of(u).iter() {
                let v = if g == k - 1 { if brk.is_none_or(|b| u >= b) { u } else { FREE } } else { last[g + 1] };
                ends[g * w + u - s] = v;
            }
        }
        for u in run_start..t {
            for &g in groups_of(u).iter() {
                let v = ends[g * w + u - s];
                if v != FREE && (last[g] == FREE || v < last[g]) {
                    last[g] = v;
                }
            }
        }
        t = run_start;
    }
    for t in s..=e {
        mask[t - s] = groups_of(t).iter().any(|&g| {
            let (a, z) = (starts[g * w + t - s], ends[g * w + t - s]);
            a != FREE && z != FREE && pos(z) - pos(a) <= max_span
        });
    }
}

/// Whether every group gets its own token of `a..=hi`, the `forced`
/// (token, group) pairs fixed. On success `sc.taken` holds the matching.
fn any_order_match<'g>(
    groups_of: impl Fn(usize) -> &'g [usize] + Copy,
    (a, hi): (usize, usize),
    s: usize,
    forced: &[(usize, usize)],
    k: usize,
    sc: &mut MarkScratch,
) -> bool {
    for t in a..=hi {
        sc.owner[t - s] = FREE;
    }
    sc.taken.iter_mut().for_each(|x| *x = FREE);
    for &(t, g) in forced.iter() {
        sc.owner[t - s] = g;
        sc.taken[g] = t;
    }
    fn kuhn<'g>(
        g: usize,
        groups_of: impl Fn(usize) -> &'g [usize] + Copy,
        (a, hi): (usize, usize),
        s: usize,
        forced: &[(usize, usize)],
        sc: &mut MarkScratch,
    ) -> bool {
        for t in a..=hi {
            if sc.stamp[t - s] == sc.generation || !groups_of(t).contains(&g) || forced.iter().any(|f| f.0 == t) {
                continue;
            }
            sc.stamp[t - s] = sc.generation;
            let holder = sc.owner[t - s];
            if holder == FREE || kuhn(holder, groups_of, (a, hi), s, forced, sc) {
                sc.owner[t - s] = g;
                sc.taken[g] = t;
                return true;
            }
        }
        false
    }
    for g in 0..k {
        if sc.taken[g] != FREE {
            continue;
        }
        sc.generation = sc.generation.wrapping_add(1);
        if sc.generation == 0 {
            sc.stamp.iter_mut().for_each(|x| *x = 0);
            sc.generation = 1;
        }
        if !kuhn(g, groups_of, (a, hi), s, forced, sc) {
            return false;
        }
    }
    true
}

pub mod from_positions {
//! Snippets located from the index positions (an index built with
//! positions): the engine already knows, from the postings, at which word
//! positions of a line the query's matched terms sit, so the locator need
//! not hash every word of the text to find them.
//!
//! Per batch, each line's doc is known (a hit's doc is kept from the
//! search; any other line is found by its `line_id`), and every matched term
//! of the session (the sinks' terms of the main query, the phrase
//! alternatives and the text-level negatives, numbered once) is read from
//! the postings ONCE per segment, seeking through the batch's sorted doc
//! ids. Each line then gets its sorted `(position, term id)` list, and the
//! locator scans the text once, without normalized strings or hashing,
//! stopping after the last word a window can use
//! ([`SnippetWindowLocator::tokenize_positioned`](crate::SnippetWindowLocator::tokenize_positioned)).
//! The window rules are the same code as the text path, so the snippets are
//! identical; a text that disagrees with its positions falls back to the
//! text path.

use std::sync::Arc;

use crate::PreparedQueryGroups;
use tantivy::postings::{Postings, TermInfo};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{DocId, DocSet, Searcher, Term, TERMINATED};

use crate::Result;

/// `u32::MAX`: no ordinal.
pub(crate) const NONE: u32 = u32::MAX;

/// [`PositionSource::pays_off`]: reading the positions pays off on a batch
/// whose texts average more than `MIN_LINE_BYTES + BYTES_PER_TERM * terms`
/// bytes. The text work it saves (hashing every word, the scan past the last
/// matched word) grows with the line; reading the postings grows with the
/// matched terms. Measured on the full library (README, "Snippets from
/// positions"): long lines with up to a few hundred terms win (15-28% at
/// 4000 lines, up to 14% at 256), short lines (a common single word) and
/// broad expansions (a capped walk, a word with all its prefixes) lose.
const MIN_LINE_BYTES: usize = 1500;
const BYTES_PER_TERM: usize = 2;

/// A line's live doc: (segment ordinal, doc id).
pub(crate) type DocKey = (u32, DocId);

/// One line's matched words: sorted `(position, term id)`.
pub(crate) type Occurrences = Vec<(u32, u32)>;

/// The postings of the `marked` line flag ([`MARKED_LINE`](crate::index::lines::MARKED_LINE):
/// the lines holding an attached mark) in `segment`; None when no line has it.
pub(crate) fn marked_postings(
    segment: &tantivy::SegmentReader,
    field: Field,
) -> Result<Option<tantivy::postings::SegmentPostings>> {
    let term = Term::from_field_u64(field, crate::index::lines::MARKED_LINE);
    Ok(segment.inverted_index(field)?.read_postings(&term, IndexRecordOption::Basic)?)
}

/// A search's matched terms and the postings to read their positions from.
#[derive(Clone)]
pub(crate) struct PositionSource {
    searcher: Searcher,
    text: Field,
    line_id: Field,
    /// Every matched term of the session, by term id.
    pub terms: crate::SlotTerms,
    /// Per matcher: term id -> ordinal in its prepared groups (or NONE).
    pub matcher_maps: Arc<[Vec<u32>]>,
    /// Per negative filter, the same.
    pub negative_maps: Arc<[Vec<u32>]>,
    /// Each hit's (line id, segment, doc), aligned with the hits.
    pub hit_docs: Vec<(u64, u32, DocId)>,
    /// Hits located from the text because their positions could not be
    /// used (a line not in the index, a text that disagrees with them).
    pub fallbacks: Arc<std::sync::atomic::AtomicUsize>,
    /// Lines whose positions were read so far, by this source and its clones
    /// (the search's decision, word windows, snippets): for the tests.
    pub reads: Arc<std::sync::atomic::AtomicUsize>,
    /// Per segment, each term's info (looked up on first use).
    term_infos: Vec<Option<Arc<[Option<TermInfo>]>>>,
}

impl PositionSource {
    pub(crate) fn new<'a>(
        searcher: Searcher,
        text: Field,
        line_id: Field,
        matchers: impl Iterator<Item = &'a PreparedQueryGroups>,
        negatives: impl Iterator<Item = &'a PreparedQueryGroups>,
    ) -> PositionSource {
        let matchers: Vec<&PreparedQueryGroups> = matchers.collect();
        let negatives: Vec<&PreparedQueryGroups> = negatives.collect();
        let mut ids: rustc_hash::FxHashMap<&str, u32> = rustc_hash::FxHashMap::default();
        let mut terms: Vec<crate::MatchedTerm> = Vec::new();
        for p in matchers.iter().chain(&negatives) {
            for o in 0..p.term_count() {
                let t = p.term_at(o);
                if !ids.contains_key(t) {
                    ids.insert(t, terms.len() as u32);
                    terms.push(p.term_shared(o).clone());
                }
            }
        }
        let map = |p: &PreparedQueryGroups| {
            let mut m = vec![NONE; terms.len()];
            for o in 0..p.term_count() {
                m[ids[p.term_at(o)] as usize] = o as u32;
            }
            m
        };
        let matcher_maps: Vec<Vec<u32>> = matchers.iter().map(|p| map(p)).collect();
        let negative_maps: Vec<Vec<u32>> = negatives.iter().map(|p| map(p)).collect();
        let segments = searcher.segment_readers().len();
        PositionSource {
            searcher,
            text,
            line_id,
            terms: terms.into(),
            matcher_maps: matcher_maps.into(),
            negative_maps: negative_maps.into(),
            hit_docs: Vec::new(),
            fallbacks: Arc::default(),
            reads: Arc::default(),
            term_infos: vec![None; segments],
        }
    }

    /// Each line's live doc, or None (not in the index). `lines`: (line id,
    /// the hit index the line is known to be, if any).
    pub(crate) fn docs_of(&self, lines: &[(u64, Option<usize>)]) -> Result<Vec<Option<DocKey>>> {
        let mut out: Vec<Option<DocKey>> = lines
            .iter()
            .map(|&(id, hit)| hit.and_then(|h| self.hit_docs.get(h)).filter(|d| d.0 == id).map(|d| (d.1, d.2)))
            .collect();
        let mut order: Vec<usize> = (0..lines.len()).filter(|&i| out[i].is_none()).collect();
        if order.is_empty() {
            return Ok(out);
        }
        // dictionary order: neighbouring lookups share the cached blocks
        order.sort_unstable_by_key(|&i| lines[i].0);
        for (ord, seg) in self.searcher.segment_readers().iter().enumerate() {
            let inv = seg.inverted_index(self.line_id)?;
            let alive = seg.alive_bitset();
            for &i in &order {
                if out[i].is_some() {
                    continue;
                }
                let term = Term::from_field_u64(self.line_id, lines[i].0);
                if let Some(mut p) = inv.read_postings(&term, IndexRecordOption::Basic)? {
                    let mut d = p.doc();
                    while d != TERMINATED {
                        if alive.is_none_or(|a| a.is_alive(d)) {
                            out[i] = Some((ord as u32, d));
                            break;
                        }
                        d = p.advance();
                    }
                }
            }
        }
        Ok(out)
    }

    /// Each term's info in segment `ord` (looked up once per search).
    fn term_infos(&mut self, ord: usize) -> Result<Arc<[Option<TermInfo>]>> {
        if let Some(infos) = &self.term_infos[ord] {
            return Ok(infos.clone());
        }
        let inv = self.searcher.segment_readers()[ord].inverted_index(self.text)?;
        let mut infos = Vec::with_capacity(self.terms.len());
        for t in self.terms.iter() {
            infos.push(inv.get_term_info(&Term::from_field_text(self.text, t))?);
        }
        let infos: Arc<[Option<TermInfo>]> = infos.into();
        self.term_infos[ord] = Some(infos.clone());
        Ok(infos)
    }

    /// Whether reading the positions should be faster than the text path
    /// for a batch of `lines` texts of `bytes` in all (see [`MIN_LINE_BYTES`]).
    pub(crate) fn pays_off(&self, lines: usize, bytes: usize) -> bool {
        bytes > lines.max(1) * (MIN_LINE_BYTES + BYTES_PER_TERM * self.terms.len())
    }

    /// Whether each of `docs` carries the `marked` line flag
    /// ([`MARKED_LINE`](crate::index::lines::MARKED_LINE): the line holds an
    /// attached mark), read from the flag's postings (false for None).
    pub(crate) fn marked_docs(&self, field: Field, docs: &[Option<DocKey>]) -> Result<Vec<bool>> {
        let mut out = vec![false; docs.len()];
        for (ord, seg) in self.searcher.segment_readers().iter().enumerate() {
            let mut wanted: Vec<(DocId, usize)> = docs
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.filter(|d| d.0 == ord as u32).map(|d| (d.1, i)))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            wanted.sort_unstable();
            let Some(mut p) = marked_postings(seg, field)? else { continue };
            for &(doc, slot) in &wanted {
                let mut d = p.doc();
                if d < doc {
                    d = p.seek(doc);
                }
                if d == TERMINATED {
                    break;
                }
                out[slot] = d == doc;
            }
        }
        Ok(out)
    }

    /// Every matched term's positions in each of `docs`: per doc, sorted
    /// `(position, term id)` pairs (empty for None). Per segment, each
    /// term's postings are walked once over the batch's sorted docs; many
    /// terms are split across threads by term.
    pub(crate) fn occurrences(&mut self, docs: &[Option<DocKey>]) -> Result<Vec<Occurrences>> {
        self.reads.fetch_add(docs.iter().flatten().count(), std::sync::atomic::Ordering::Relaxed);
        let mut out: Vec<Occurrences> = vec![Vec::new(); docs.len()];
        let segments = self.searcher.segment_readers().len();
        for ord in 0..segments {
            // this segment's docs, sorted, with the slots wanting them
            let mut wanted: Vec<(DocId, usize)> = docs
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.filter(|d| d.0 == ord as u32).map(|d| (d.1, i)))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            wanted.sort_unstable();
            let seg = &self.searcher.segment_readers()[ord];
            let inv = seg.inverted_index(self.text)?;
            let infos = self.term_infos(ord)?;
            let present: Vec<(u32, &TermInfo)> =
                infos.iter().enumerate().filter_map(|(id, i)| i.as_ref().map(|i| (id as u32, i))).collect();
            // Work split across cores in two ways: by term (opening a posting
            // list is the fixed cost: at least 64 terms a part) and by doc
            // range (each part reopens its terms: at least 512 docs a part).
            let threads = crate::search::searcher::pool::search_pool().current_num_threads();
            // (a small batch reads on the caller's thread; a big one on the
            // persistent search pool)
            let term_parts = if present.len() < 128 { 1 } else { threads.min(present.len() / 64) };
            let doc_parts = if wanted.len() < 1024 { 1 } else { (threads / term_parts).min(wanted.len() / 512).max(1) };
            let inv = &inv;
            let read = |terms: &[(u32, &TermInfo)], wanted: &[(DocId, usize)]| -> Result<Vec<(usize, u32, u32)>> {
                let mut found: Vec<(usize, u32, u32)> = Vec::new();
                let mut buf: Vec<u32> = Vec::new();
                for &(id, info) in terms {
                    let mut p = inv.read_postings_from_terminfo(info, IndexRecordOption::WithFreqsAndPositions)?;
                    let mut w = 0;
                    while w < wanted.len() {
                        let target = wanted[w].0;
                        let mut d = p.doc();
                        if d < target {
                            d = p.seek(target);
                        }
                        if d == TERMINATED {
                            break;
                        }
                        if d == target {
                            p.positions(&mut buf);
                            // the same doc may be wanted by several slots
                            while w < wanted.len() && wanted[w].0 == target {
                                found.extend(buf.iter().map(|&pos| (wanted[w].1, pos, id)));
                                w += 1;
                            }
                        } else {
                            // skip the wanted docs the postings jumped over
                            w += wanted[w..].partition_point(|x| x.0 < d);
                        }
                    }
                }
                Ok(found)
            };
            let found: Vec<Vec<(usize, u32, u32)>> = if term_parts * doc_parts <= 1 {
                vec![read(&present, &wanted)?]
            } else {
                let term_chunk = present.len().div_ceil(term_parts);
                let doc_chunk = wanted.len().div_ceil(doc_parts);
                let read = &read;
                let wanted = &wanted;
                let parts: Vec<_> = present
                    .chunks(term_chunk)
                    .flat_map(|t| wanted.chunks(doc_chunk).map(move |d| (t, d)))
                    .collect();
                use rayon::prelude::*;
                crate::search::searcher::pool::search_pool()
                    .install(|| parts.par_iter().map(|&(t, d)| read(t, d)).collect::<Result<Vec<_>>>())?
            };
            for (slot, pos, id) in found.into_iter().flatten() {
                out[slot].push((pos, id));
            }
        }
        for o in &mut out {
            // a term twice at one position (a paired reading repeating its
            // word) is one occurrence: each word there checks it
            o.sort_unstable();
            o.dedup();
        }
        Ok(out)
    }
}
}

pub mod query_groups {
//! Port of FtsLib `PreparedQueryGroups.cs` (KitveiHakodesh, current).
//!
//! Immutable term→group lookup for one query, prepared ONCE and shared by
//! every snippet build over that query's results, across result lines and
//! threads. Preparing once keeps per-line snippet cost independent of how
//! many terms the query expanded to.
//!
//! With tantivy, each AND group's expansion comes straight from that group's
//! `MatchedTermsSink` after the search, so no re-expansion is needed.


use rustc_hash::FxHashMap;

use crate::MatchedTerm;

/// One query term: its ordinal (0..term_count, first-seen order over the
/// groups) and the indices of every group that contains it.
#[derive(Debug, Clone, Copy)]
pub struct PreparedTerm<'a> {
    /// Position in the first-seen term list; what a mark's term ordinal means.
    pub ordinal: usize,
    /// Every group (AND slot) this term satisfies.
    pub groups: &'a [usize],
}

/// One term of a [`PreparedQueryGroups`] as plain data (see `PreparedQueryGroups::parts`).
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct PreparedTermParts {
    pub(crate) term: MatchedTerm,
    pub(crate) groups: Vec<usize>,
    pub(crate) typed: Option<usize>,
}

/// Frozen term→group map for one query. Safe to share across threads.
#[derive(Debug, Clone)]
pub struct PreparedQueryGroups {
    /// FxHash: the snippet locator probes this once per token of every
    /// located line, so hashing speed matters; the map is built from query
    /// terms only (no untrusted-key DoS concern). Lookup results are the same
    /// as with any hasher.
    /// Each term's ordinal; the text is shared with `terms`.
    ordinals: FxHashMap<MatchedTerm, u32>,
    /// Bit `min(len, 63)` set for every term's byte length: a token whose
    /// length has no bit cannot be a term, so most tokens skip the hash.
    len_mask: u64,
    /// 256-bit sets of every term's second byte (its first Hebrew letter's
    /// distinguishing byte) and last byte. Same idea: a cheap necessary
    /// condition checked before hashing. Empty terms are kept out of these
    /// filters (`has_empty` sends empty probes straight to the map).
    second_byte: [u64; 4],
    last_byte: [u64; 4],
    has_empty: bool,
    /// Each term's groups by ordinal: a caller holding an ordinal reads them
    /// without hashing.
    groups_by_ordinal: Vec<Vec<usize>>,
    terms: Vec<MatchedTerm>,
    group_count: usize,
    /// Per term ordinal, the first group it was typed in (see
    /// [`with_typed`](Self::with_typed)); empty: no term is a typed word.
    typed: Vec<Option<usize>>,
}

impl PreparedQueryGroups {
    /// AND-group semantics: OR within each group, AND across groups (the
    /// shape produced by query expansion: one group per query token). A term
    /// may appear in several groups and maps to all of them.
    pub fn from_groups<G, T>(query_groups: &[G]) -> PreparedQueryGroups
    where
        G: AsRef<[T]>,
        T: AsRef<str>,
    {
        Self::build(query_groups, |term: &T| MatchedTerm::from(term.as_ref()))
    }

    /// [`from_groups`](Self::from_groups) on a search's matched terms, their
    /// texts shared, not copied.
    pub(crate) fn from_shared(slots: &[crate::SlotTerms]) -> PreparedQueryGroups {
        Self::build(slots, |term: &MatchedTerm| term.clone())
    }

    /// The map of `query_groups`; `named` gives a term's text to keep (asked
    /// once per distinct term).
    fn build<G, T>(query_groups: &[G], named: impl Fn(&T) -> MatchedTerm) -> PreparedQueryGroups
    where
        G: AsRef<[T]>,
        T: AsRef<str>,
    {
        let mut building: Vec<(MatchedTerm, Vec<usize>)> = Vec::new();
        let mut index: FxHashMap<&str, usize> = FxHashMap::default();
        for (gi, group) in query_groups.iter().enumerate() {
            for term in group.as_ref() {
                let slot = Self::slot_for(term.as_ref(), || named(term), &mut building, &mut index);
                let groups = &mut building[slot].1;
                if !groups.contains(&gi) {
                    groups.push(gi);
                }
            }
        }
        Self::freeze(building, query_groups.len())
    }

    /// Literal-term semantics: every term occurrence is its own AND group, so
    /// a term repeated N times must appear at least N times in the window.
    pub fn from_literal_terms<T: AsRef<str>>(query_terms: &[T]) -> PreparedQueryGroups {
        let mut building: Vec<(MatchedTerm, Vec<usize>)> = Vec::new();
        let mut index: FxHashMap<&str, usize> = FxHashMap::default();
        for (g, term) in query_terms.iter().enumerate() {
            let slot = Self::slot_for(term.as_ref(), || term.as_ref().into(), &mut building, &mut index);
            building[slot].1.push(g);
        }
        Self::freeze(building, query_terms.len())
    }

    /// Literal terms for find in an open text
    /// ([`SnippetWindowLocator::find_all_matches`](crate::SnippetWindowLocator::find_all_matches)):
    /// every word of `words` as the line scanner normalizes it (`keep_marks`:
    /// as a marks-keeping locator does), in order, each word position its
    /// own group; with `ignore_quotes` its quotes removed (a word left with
    /// none is dropped). The words are scanned as one text, so a paired
    /// reading `(X) [Y]` typed among them is one position, as in the text:
    /// X and Y are one group, either one fills it (issue #55 item 69).
    pub fn from_text_words<T: AsRef<str>>(words: &[T], keep_marks: bool, ignore_quotes: bool) -> PreparedQueryGroups {
        let joined = words.iter().map(|w| w.as_ref()).collect::<Vec<_>>().join(" ");
        let mut groups: Vec<Vec<String>> = Vec::new();
        let mut last: Option<usize> = None;
        crate::tokenizer::html_tokenizer::scan_with(&joined, keep_marks, |term, span| {
            let term: String = if ignore_quotes {
                term.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect()
            } else {
                term.to_string()
            };
            if term.is_empty() {
                return;
            }
            match groups.last_mut() {
                Some(group) if last == Some(span.position) => {
                    if !group.contains(&term) {
                        group.push(term);
                    }
                }
                _ => groups.push(vec![term]),
            }
            last = Some(span.position);
        });
        if groups.iter().all(|g| g.len() == 1) {
            let terms: Vec<&str> = groups.iter().map(|g| g[0].as_str()).collect();
            return Self::from_literal_terms(&terms);
        }
        Self::from_groups(&groups)
    }

    /// The term's place in `building` (added when new). `index` borrows the
    /// caller's terms: `named` once per distinct term, a fast hash (a broad
    /// expansion hands over thousands of terms).
    fn slot_for<'a>(
        term: &'a str,
        named: impl FnOnce() -> MatchedTerm,
        building: &mut Vec<(MatchedTerm, Vec<usize>)>,
        index: &mut FxHashMap<&'a str, usize>,
    ) -> usize {
        if let Some(&i) = index.get(term) {
            return i;
        }
        index.insert(term, building.len());
        building.push((named(), Vec::with_capacity(1)));
        building.len() - 1
    }

    fn freeze(building: Vec<(MatchedTerm, Vec<usize>)>, group_count: usize) -> PreparedQueryGroups {
        let mut ordinals = FxHashMap::default();
        ordinals.reserve(building.len());
        let mut terms = Vec::with_capacity(building.len());
        let mut len_mask = 0u64;
        let mut second_byte = [0u64; 4];
        let mut last_byte = [0u64; 4];
        let mut has_empty = false;
        let mut groups_by_ordinal = Vec::with_capacity(building.len());
        for (ordinal, (term, groups)) in building.into_iter().enumerate() {
            len_mask |= 1u64 << term.len().min(63);
            match Self::probe_bytes(&term) {
                Some((a, z)) => {
                    second_byte[a as usize >> 6] |= 1u64 << (a & 63);
                    last_byte[z as usize >> 6] |= 1u64 << (z & 63);
                }
                None => has_empty = true,
            }
            terms.push(term.clone());
            groups_by_ordinal.push(groups);
            ordinals.insert(term, ordinal as u32);
        }
        PreparedQueryGroups {
            ordinals,
            len_mask,
            second_byte,
            last_byte,
            has_empty,
            groups_by_ordinal,
            terms,
            group_count,
            typed: Vec::new(),
        }
    }

    /// Tells which terms are the query's words as typed: `words[g]` are group
    /// g's (its alternatives'). A term equal to one of its own group's, nikud,
    /// te'amim and quotes aside, is a typed word; any other term came from an
    /// expansion. Read only to choose among equally tight windows
    /// ([`SnippetWindowLocator::set_word_span`](crate::SnippetWindowLocator::set_word_span)).
    pub fn with_typed<T: AsRef<str>>(mut self, words: &[Vec<T>]) -> PreparedQueryGroups {
        let free = |c: char| {
            use crate::tokenizer::character_classifier::{is_term_mark, is_term_quote};
            is_term_mark(c) || is_term_quote(c)
        };
        let mut forms: FxHashMap<String, Vec<usize>> = FxHashMap::default();
        for (g, group) in words.iter().enumerate() {
            for word in group {
                // as the scanner writes it in a line; two words are no term
                let mut scanned: Vec<String> = Vec::new();
                crate::tokenizer::html_tokenizer::scan_with(word.as_ref(), false, |w, _| scanned.push(w.replace(free, "")));
                if let [form] = scanned.as_slice() {
                    if !form.is_empty() {
                        forms.entry(form.clone()).or_default().push(g);
                    }
                }
            }
        }
        let typed: Vec<Option<usize>> = self
            .terms
            .iter()
            .zip(&self.groups_by_ordinal)
            .map(|(term, groups)| {
                let of = if term.contains(free) { forms.get(&term.replace(free, "")) } else { forms.get(term.as_str()) };
                of?.iter().copied().find(|g| groups.contains(g))
            })
            .collect();
        self.typed = if typed.iter().any(Option::is_some) { typed } else { Vec::new() };
        self
    }

    /// The first group the term was typed in, or None: an expansion's term
    /// (see [`with_typed`](Self::with_typed)).
    pub fn typed_group(&self, ordinal: usize) -> Option<usize> {
        self.typed.get(ordinal).copied().flatten()
    }

    /// Some term is known to be a typed word.
    pub fn has_typed(&self) -> bool {
        !self.typed.is_empty()
    }

    /// The map as plain data (a saved matcher): per term ordinal its text,
    /// its groups and the group it was typed in, then the group count.
    pub(crate) fn parts(&self) -> (Vec<PreparedTermParts>, usize) {
        let terms = (0..self.terms.len())
            .map(|o| PreparedTermParts {
                term: self.terms[o].clone(),
                groups: self.groups_by_ordinal[o].clone(),
                typed: self.typed_group(o),
            })
            .collect();
        (terms, self.group_count)
    }

    /// [`parts`](Self::parts) read back; None when they are not a map this
    /// type makes (a term twice, a group out of order or range, a group with
    /// no term, which also bounds `group_count` by the data).
    pub(crate) fn from_parts(terms: Vec<PreparedTermParts>, group_count: usize) -> Option<PreparedQueryGroups> {
        let memberships: usize = terms.iter().map(|t| t.groups.len()).sum();
        if group_count > memberships {
            return None;
        }
        let mut held = vec![false; group_count];
        let mut typed = Vec::with_capacity(terms.len());
        let mut building = Vec::with_capacity(terms.len());
        for t in terms {
            if t.groups.is_empty() || !t.groups.windows(2).all(|w| w[0] < w[1]) || t.typed.is_some_and(|g| !t.groups.contains(&g)) {
                return None;
            }
            for &g in &t.groups {
                *held.get_mut(g)? = true;
            }
            typed.push(t.typed);
            building.push((t.term, t.groups));
        }
        let count = building.len();
        let mut map = Self::freeze(building, group_count);
        if map.ordinals.len() != count || !held.iter().all(|&h| h) {
            return None;
        }
        map.typed = if typed.iter().any(Option::is_some) { typed } else { Vec::new() };
        Some(map)
    }

    /// Number of AND groups the sliding window must cover.
    pub fn group_count(&self) -> usize {
        self.group_count
    }

    /// True when the query has no terms at all; no snippet possible.
    pub fn is_empty(&self) -> bool {
        self.group_count == 0
    }

    /// Number of distinct terms; ordinals are 0..term_count.
    pub fn term_count(&self) -> usize {
        self.terms.len()
    }

    /// The term with the given ordinal.
    pub fn term_at(&self, ordinal: usize) -> &str {
        &self.terms[ordinal]
    }

    /// [`term_at`](Self::term_at), to share.
    pub(crate) fn term_shared(&self, ordinal: usize) -> &MatchedTerm {
        &self.terms[ordinal]
    }

    /// The term's ordinal and groups, or None when it is not part of the
    /// query. Allocation-free: probes the map by `&str`.
    pub fn get(&self, term: &str) -> Option<PreparedTerm<'_>> {
        if self.len_mask & (1u64 << term.len().min(63)) == 0 {
            return None; // no term has this byte length
        }
        match Self::probe_bytes(term) {
            Some((a, z)) => {
                let has = |set: &[u64; 4], x: u8| set[x as usize >> 6] & (1u64 << (x & 63)) != 0;
                if !has(&self.second_byte, a) || !has(&self.last_byte, z) {
                    return None; // no term has these bytes there
                }
            }
            None if !self.has_empty => return None,
            None => {}
        }
        let ordinal = *self.ordinals.get(term)? as usize;
        Some(PreparedTerm { ordinal, groups: self.groups_at(ordinal) })
    }

    /// The bytes the pre-filters key on: the second byte (the first byte when
    /// the string has one) and the last byte. None for the empty string.
    #[inline(always)]
    fn probe_bytes(s: &str) -> Option<(u8, u8)> {
        let b = s.as_bytes();
        let last = *b.last()?;
        Some((b[1.min(b.len() - 1)], last))
    }

    /// The groups of the term with the given ordinal.
    pub fn groups_at(&self, ordinal: usize) -> &[usize] {
        &self.groups_by_ordinal[ordinal]
    }
}
}

pub mod session {
//! The per-search snippet session ([`SnippetSession`]): the search's ways of
//! matching (`Matcher`), its text-level negatives (`NegativeFilter`) and
//! term table, and the located [`Snippet`]s, [`WordWindow`]s and [`HitLines`].

use serde::{Deserialize, Serialize};
use tantivy::DocId;

use crate::search::searcher::{CancelToken, PlacedHit};
use crate::{Error, MatchedTerm, PreparedQueryGroups, Proximity, Result, SlotTerms, SnippetWindowLocator};

/// Snippet flag: "…" before the window.
pub const SNIPPET_FLAG_LEADING_ELLIPSIS: u32 = 1;
/// Snippet flag: "…" after the window.
pub const SNIPPET_FLAG_TRAILING_ELLIPSIS: u32 = 2;

/// A located snippet that passed the match and word-distance filters
/// (FtsLib's descriptor, as copied onto `FtsHit`). Offsets are UTF-16 units
/// into the text the host passed in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snippet {
    /// Raw span of the tightest window (smaller = closer).
    pub score: usize,
    /// Words between the matched slots in the tightest window.
    pub word_distance: usize,
    /// Words the window spans after context expansion; fewer than the
    /// context means "short". What to do then is the host's business (the
    /// KitveiHakodesh host joins the line with its neighbours and locates
    /// again); the engine only locates the text it is given.
    pub window_word_count: usize,
    pub start: usize,
    pub end: usize,
    /// (start, length, termId) triples; termId indexes the session's term table.
    pub marks: Vec<u32>,
    pub flags: u32,
    /// A cross-line snippet: the offsets are into the two lines joined as
    /// `line + "\n" + next_line`, and this is the UTF-16 offset of that
    /// `\n` (the line break; a renderer shows it as `<br>`). None: an
    /// in-line snippet, offsets into the line itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_at: Option<usize>,
    /// The term ids of the best window's own matched words, no context word,
    /// in word order (see `SnippetWindowLocator::last_window_terms`): what a
    /// relevance sort reads, whatever context is shown. Empty for a line regex.
    #[serde(default)]
    pub window_terms: Vec<u32>,
}

impl Snippet {
    /// True when the window holds fewer words than `context_words`.
    pub fn is_short(&self, context_words: usize) -> bool {
        self.window_word_count < context_words
    }
}

/// One search's matched-term strings, numbered in first-seen order.
#[derive(Debug, Default)]
pub(crate) struct TermTable {
    pub(crate) ids: std::collections::HashMap<MatchedTerm, u32>,
    pub(crate) terms: Vec<MatchedTerm>,
    pub(crate) sent: usize,
    /// Per matcher, each prepared term ordinal's search-wide id
    /// ([`MARK_UNSET`] until first seen, [`MARK_DROPPED`] for an
    /// unmarked-only term): a mark looks its term up once per search, not
    /// once per mark (issue #55 item 73).
    pub(crate) mark_ids: Vec<Vec<u32>>,
}

/// A [`TermTable::mark_ids`] slot not numbered yet.
const MARK_UNSET: u32 = u32::MAX;
/// A [`TermTable::mark_ids`] slot of a term whose marks are dropped.
const MARK_DROPPED: u32 = u32::MAX - 1;

impl TermTable {
    fn id_of(&mut self, term: &MatchedTerm) -> u32 {
        if let Some(&id) = self.ids.get(term.as_str()) {
            return id;
        }
        let id = self.terms.len() as u32;
        self.terms.push(term.clone());
        self.ids.insert(term.clone(), id);
        id
    }
}

/// The per-search state for snippet location: the prepared term→group map
/// (built once from the groups' sinks), the filters, and the term table.
pub struct SnippetSession {
    /// The main query's matcher (None when it cannot match), then one per
    /// phrase alternative. `locate` takes the first that passes.
    pub(crate) matchers: Vec<Matcher>,
    /// Main-query settings, used to build its matcher.
    pub(crate) original_group_count: usize,
    pub(crate) require_ordered: bool,
    pub(crate) max_word_distance: usize,
    /// Groups a window must cover (0 = all). See `SearchRequest::min_groups`.
    pub(crate) min_groups: usize,
    pub(crate) context_words: usize,
    pub(crate) keep_marks: bool,
    /// Text-level negative filters (see [`ExcludeSpec`](crate::ExcludeSpec)): the negative
    /// query and its phrase alternatives; a line any of them finds is dropped.
    pub(crate) negative: Vec<NegativeFilter>,
    pub(crate) terms: TermTable,
    pub(crate) locator: SnippetWindowLocator,
    /// One locator per `locate_many` worker, kept across batches.
    pub(crate) pool: Vec<SnippetWindowLocator>,
    /// True when some hits may fail the text-level checks (FtsLib's
    /// distance / order, proximity without positions, a looser phrase
    /// alternative, the text-level negative): an exact count then needs
    /// the lines' texts. False: every hit passes, the hit list is exact.
    pub(crate) count_needs_text: bool,
    /// The search's cancel token (None: not cancellable).
    pub(crate) cancel: Option<CancelToken>,
    /// Cross-line matching is on: a next line's text given with a hit may
    /// complete its match (see [`locate_pair`](Self::locate_pair)).
    pub(crate) cross_line: bool,
    /// An index with positions: the matched terms' postings, for
    /// [`try_locate_lines`](Self::try_locate_lines). None: text path only.
    pub(crate) positions: Option<crate::search::snippets::from_positions::PositionSource>,
    /// See [`force_positions`](Self::force_positions).
    pub(crate) force_positions: bool,
    /// Terms matched only by [`GroupSpec::Unmarked`](crate::GroupSpec::Unmarked) members: their marks
    /// are dropped. Empty (the usual case): nothing is checked.
    pub(crate) unmarked: std::collections::HashSet<MatchedTerm>,
    /// Each query group's matched index terms, by group (see
    /// [`group_terms`](Self::group_terms)).
    pub(crate) group_terms: Vec<SlotTerms>,
    /// See [`set_match_mode`](Self::set_match_mode).
    pub(crate) match_mode: crate::MatchMode,
    /// The locators pick the word-tightest window (an index with
    /// positions, issue #21; see `SnippetWindowLocator::set_word_span`).
    pub(crate) word_span: bool,
    /// See `SearchRequest::word_windows`.
    pub(crate) word_windows: bool,
    /// A line-regex search (Otzaria's Line kind, `SearchRequest::line_regex`):
    /// the pattern decides each hit on its text (the hits are candidates)
    /// and marks every match; the matchers are unused.
    pub(crate) line: Option<LineSearch>,
}

/// The line pattern of a line-regex search and the term its marks name.
#[derive(Clone)]
pub(crate) struct LineSearch {
    pub(crate) plan: std::sync::Arc<crate::search::_regex::line::LinePlan>,
    /// The pattern as the host typed it: the one term of the term table.
    pub(crate) term: MatchedTerm,
    /// The index's lines are built of parts (`LineFields::text_parts`): the
    /// line view reads them as its scanner does ([`LineView::set_parts`](crate::search::_regex::line::LineView::set_parts)).
    pub(crate) parts: bool,
}

thread_local! {
    static LINE_VIEW: std::cell::RefCell<crate::search::_regex::line::LineView> = Default::default();
}

impl LineSearch {
    /// The matches of `text` as UTF-16 `(start, end)` ranges; empty: no match.
    fn ranges(&self, text: &str) -> Vec<(u32, u32)> {
        LINE_VIEW.with(|v| {
            let mut v = v.borrow_mut();
            v.set_parts(self.parts);
            self.plan.match_ranges(text, &mut v)
        })
    }

    /// Whether `text` matches (no ranges built).
    fn passes(&self, text: &str) -> bool {
        LINE_VIEW.with(|v| {
            let mut v = v.borrow_mut();
            v.set_parts(self.parts);
            v.fill(text, false);
            self.plan.is_match(&v.text)
        })
    }

    /// Runs `f` on every text, across the search pool for a large batch
    /// (contiguous chunks, results in input order); checks `cancel` per chunk.
    fn run<T: Send>(&self, texts: &[&str], cancel: Option<&CancelToken>, f: impl Fn(&Self, &str) -> T + Sync) -> Result<Vec<T>> {
        CancelToken::check(cancel)?;
        let bytes: usize = texts.iter().map(|t| t.len()).sum();
        let pool = crate::search::searcher::pool::search_pool();
        if texts.len() < 2 || !crate::search::searcher::pool::parallel(bytes, crate::search::searcher::pool::PARALLEL_MIN_BYTES) {
            return Ok(texts.iter().map(|t| f(self, t)).collect());
        }
        use rayon::prelude::*;
        let chunk = texts.len().div_ceil(pool.current_num_threads() * 4).max(1);
        let parts: Vec<Result<Vec<T>>> = pool.install(|| {
            texts
                .par_chunks(chunk)
                .map(|part| {
                    CancelToken::check(cancel)?;
                    Ok(part.iter().map(|t| f(self, t)).collect())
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
}

/// Term id -> ordinal maps of a positioned locate (see `crate::search::snippets::from_positions`):
/// one per matcher and per negative filter. Empty: the text path.
#[derive(Clone, Copy, Default)]
pub(crate) struct TermMaps<'a> {
    pub matchers: &'a [Vec<u32>],
    pub negatives: &'a [Vec<u32>],
}

impl TermMaps<'_> {
    fn matcher(&self, i: usize) -> &[u32] {
        self.matchers.get(i).map_or(&[], |m| m.as_slice())
    }
    fn negative(&self, i: usize) -> &[u32] {
        self.negatives.get(i).map_or(&[], |m| m.as_slice())
    }
}

/// One way a line can match: prepared terms plus the filters to apply.
/// A clone shares the terms (a streamed search's hit filter and cross-line
/// pass each hold one).
#[derive(Clone)]
pub(crate) struct Matcher {
    pub(crate) prepared: std::sync::Arc<PreparedQueryGroups>,
    pub(crate) original_group_count: usize,
    pub(crate) require_ordered: bool,
    pub(crate) max_word_distance: usize,
    pub(crate) min_groups: usize,
    /// Otzaria's proximity: replaces the three FtsLib filters above.
    pub(crate) proximity: Option<Proximity>,
    /// Across a line break, the rule a span query applied in-line (per-pair
    /// gaps, a phrase alternative) is checked on the joined text: the
    /// locator's own proximity, so both index flavours give the same
    /// cross-line hits. None: the in-line rule.
    pub(crate) cross_proximity: Option<Proximity>,
}

impl Matcher {
    /// The most positions a crossing match spans on the two lines joined
    /// (its last matched word's position minus its first), as [`locate`]
    /// (`crossing`) decides it on positions: an ordered proximity's gaps
    /// plus one each, an any-order window's span, FtsLib's distance plus
    /// one per slot but the first (`locate_tokenized_within`'s `max_span`).
    /// None: no limit (a gap or the distance unbounded, words anywhere).
    ///
    /// [`locate`]: Matcher::locate
    pub(crate) fn cross_span(&self) -> Option<usize> {
        if let Some(p) = self.cross_proximity.as_ref().or(self.proximity.as_ref()) {
            return match p {
                Proximity::Ordered { gaps } => gaps.iter().try_fold(0usize, |span, &g| {
                    (g != crate::search::options::ProximitySpec::NO_LIMIT).then(|| span.saturating_add(g as usize + 1))
                }),
                Proximity::AnyOrder { max_span } => Some(*max_span as usize),
            };
        }
        if self.max_word_distance == usize::MAX {
            return None;
        }
        let all = self.prepared.group_count();
        let denominator = if self.min_groups > 0 && self.min_groups < all {
            self.min_groups
        } else if self.original_group_count > 0 {
            self.original_group_count
        } else {
            all
        };
        Some(self.max_word_distance.saturating_add(denominator.saturating_sub(1)))
    }

    /// A passing snippet with marks holding THIS matcher's term ordinals,
    /// over the text the locator last tokenized (`crossing`: two lines
    /// joined by `tokenize_pair`; the window must cross the break).
    /// `map`: the positioned locate's term map (see [`TermMaps`]).
    pub(crate) fn locate(&self, locator: &mut SnippetWindowLocator, crossing: bool, map: &[u32]) -> Option<Snippet> {
        if let Some(proximity) = self.cross_proximity.as_ref().filter(|_| crossing) {
            let d = locator.locate_proximity_tokenized_mapped(&self.prepared, map, proximity);
            return SnippetSession::raw(d, usize::MAX);
        }
        if let Some(proximity) = &self.proximity {
            let d = locator.locate_proximity_tokenized_mapped(&self.prepared, map, proximity);
            return SnippetSession::raw(d, usize::MAX);
        }
        locator.set_min_groups(self.min_groups);
        let d = locator.locate_tokenized_passing(
            &self.prepared,
            map,
            self.require_ordered,
            self.original_group_count,
            self.max_word_distance,
        );
        SnippetSession::raw(d, self.max_word_distance)
    }
}

/// One hit's texts: the line, and the next line's when the match may
/// continue onto it (cross-line matching).
pub(crate) type HitText<'a> = (&'a str, Option<&'a str>);

/// First matcher that passes, with its index. The line alone first (an
/// in-line match wins); then, given the next line's text and cross-line
/// matching on, the two lines joined (the snippet's `break_at` set). The
/// negative filter reads the line alone (the hit's line, as the index-level
/// negative query).
fn locate_with(
    matchers: &[Matcher],
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    (text, next): HitText<'_>,
) -> Option<(usize, Snippet)> {
    if text.is_empty() {
        return None; // the locator never matches an empty text
    }
    // Scan the text once; the negative filter and every matcher reuse the
    // tokens (they depend on the text only, not on the query).
    locator.tokenize(text);
    locate_tokenized_with(matchers, negative, locator, (text, next), TermMaps::default())
}

/// [`locate_with`] over the text the locator already tokenized (plainly,
/// or from the positions with `maps`).
fn locate_tokenized_with(
    matchers: &[Matcher],
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    (text, next): HitText<'_>,
    maps: TermMaps<'_>,
) -> Option<(usize, Snippet)> {
    if negated(negative, locator, || crate::tokenizer::character_classifier::contains_attached_marks(text), maps) {
        return None;
    }
    if let Some(found) =
        matchers.iter().enumerate().find_map(|(i, m)| m.locate(locator, false, maps.matcher(i)).map(|s| (i, s)))
    {
        return Some(found);
    }
    let next = next.filter(|n| !n.is_empty())?;
    // only `locate_with` gives a next line, after `tokenize(text)`
    let at = locator.tokenize_pair_after_left(text, next);
    matchers.iter().enumerate().find_map(|(i, m)| {
        m.locate(locator, true, &[]).map(|mut s| {
            s.break_at = Some(at);
            (i, s)
        })
    })
}

/// True when the text-level negatives drop the tokenized line (an excluded
/// phrase present, a required one absent). `marked`: whether the line
/// carries an attached mark (asked only for a vocalized negative).
fn negated(
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    marked: impl Fn() -> bool,
    maps: TermMaps<'_>,
) -> bool {
    negative.iter().enumerate().any(|(i, n)| {
        // a vocalized negative sees only lines that carry a mark (Otzaria's
        // vocalized field)
        if n.required {
            return !n.excludes(locator, 0, maps.negative(i));
        }
        (!n.vocalized || marked()) && n.excludes(locator, 0, maps.negative(i))
    })
}

/// Whether a negative (not a required phrase) drops the line the locator
/// holds: a cross-line pair's own line, whose positive words the cross-line
/// pass already decided across the break.
pub(crate) fn excluded_tokenized(negative: &[NegativeFilter], locator: &mut SnippetWindowLocator, marked: bool, maps: TermMaps<'_>) -> bool {
    negative
        .iter()
        .enumerate()
        .any(|(i, n)| !n.required && (!n.vocalized || marked) && n.excludes(locator, 0, maps.negative(i)))
}

/// [`locate_tokenized_with`]'s decision for a line loaded from its index
/// positions ([`SnippetWindowLocator::tokenize_occurrences`]): the same
/// negatives and matchers, in-line only (issue #21, `crate::search::searcher::streamed_hits`).
/// Whether a hit passes, decided on the tokens the locator holds (from the
/// index positions), with its word-level descriptor: the first matcher that
/// passes and its best window's word positions (the window's words, as that
/// matcher's term ordinals: `locator.last_window_terms()`).
pub(crate) fn decide_tokenized(
    matchers: &[Matcher],
    negative: &[NegativeFilter],
    locator: &mut SnippetWindowLocator,
    marked: bool,
    maps: TermMaps<'_>,
) -> Option<WordWindow> {
    if negated(negative, locator, || marked, maps) {
        return None;
    }
    for (i, m) in matchers.iter().enumerate() {
        if m.locate(locator, false, maps.matcher(i)).is_some() {
            // no window known: no descriptor (finishing then locates from the text)
            return Some(match locator.last_window_positions() {
                Some((left, right)) => WordWindow { matcher: i as u32, left: left as u32, right: right as u32 },
                None => WordWindow::NONE,
            });
        }
    }
    None
}

/// A hit's word-level descriptor (see `SearchRequest::word_windows`): which
/// way of matching passed (`matcher`, an index into the session's ways) and
/// its best window as the word positions of the first and last matched
/// words. Decided from the index positions with no text; turned into text
/// offsets by [`SearchResult::finish_windows`](crate::SearchResult::finish_windows). [`WordWindow::NONE`]: no
/// word-level descriptor (a cross-line pair: located from its two lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordWindow {
    pub matcher: u32,
    pub left: u32,
    pub right: u32,
}

impl WordWindow {
    pub const NONE: WordWindow = WordWindow { matcher: u32::MAX, left: u32::MAX, right: u32::MAX };

    /// False for [`WordWindow::NONE`].
    pub fn is_some(&self) -> bool {
        self.matcher != u32::MAX
    }
}

/// The kept word-level descriptors of a run of hits, each with its window's
/// own words (its matcher's term ordinals, `SnippetWindowLocator::last_window_terms`):
/// both come from one read of the hit's positions. Memory per hit: 12 bytes of
/// window, 8 of offset and 4 per matched word of the window (one or more per
/// query word), only for a search with `SearchRequest::word_windows`.
#[derive(Debug, Clone, Default)]
pub(crate) struct HitWindows {
    windows: Vec<WordWindow>,
    /// Where each hit's words end in `words`.
    ends: Vec<usize>,
    words: Vec<u32>,
}

impl HitWindows {
    pub(crate) fn len(&self) -> usize {
        self.windows.len()
    }

    pub(crate) fn push(&mut self, window: WordWindow, words: &[u32]) {
        self.windows.push(window);
        self.words.extend_from_slice(words);
        self.ends.push(self.words.len());
    }

    /// `n` hits with no descriptor ([`WordWindow::NONE`]).
    pub(crate) fn push_none(&mut self, n: usize) {
        self.windows.resize(self.windows.len() + n, WordWindow::NONE);
        self.ends.resize(self.ends.len() + n, self.words.len());
    }

    pub(crate) fn append(&mut self, other: &HitWindows) {
        let base = self.words.len();
        self.windows.extend_from_slice(&other.windows);
        self.words.extend_from_slice(&other.words);
        self.ends.extend(other.ends.iter().map(|e| base + e));
    }

    pub(crate) fn truncate(&mut self, n: usize) {
        self.windows.truncate(n);
        self.ends.truncate(n);
        self.words.truncate(self.ends.last().copied().unwrap_or(0));
    }

    /// The hits at `at`, in that order.
    pub(crate) fn pick(&self, at: impl Iterator<Item = usize>) -> HitWindows {
        let mut out = HitWindows::default();
        at.for_each(|i| out.push(self.windows[i], self.words_of(i)));
        out
    }

    pub(crate) fn windows(&self) -> &[WordWindow] {
        &self.windows
    }

    pub(crate) fn words_of(&self, i: usize) -> &[u32] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.words[start..self.ends[i]]
    }
}

/// One hit for [`SnippetSession::try_locate_lines`]: its lines, and the
/// hit's index in [`SearchResult::hits`](crate::SearchResult::hits) when known (the line whose id is
/// that hit's `line_id` then needs no lookup).
#[derive(Debug, Clone, Copy)]
pub struct HitLines<'a> {
    pub hit: Option<usize>,
    /// `(line_id, text)` in document order; empty texts are skipped.
    pub lines: &'a [(u64, &'a str)],
}

/// A hit's lines joined as FtsLib's `JoinWithNeighbourLines` does: the
/// non-empty texts, single spaces between.
fn join_lines<'a>(lines: &[(u64, &'a str)]) -> std::borrow::Cow<'a, str> {
    let mut texts = lines.iter().map(|l| l.1).filter(|t| !t.is_empty());
    let Some(first) = texts.next() else { return std::borrow::Cow::Borrowed("") };
    let mut rest = texts.peekable();
    if rest.peek().is_none() {
        return std::borrow::Cow::Borrowed(first);
    }
    let mut s = first.to_string();
    for t in rest {
        s.push(' ');
        s.push_str(t);
    }
    std::borrow::Cow::Owned(s)
}

/// The excluded words checked on the line text: a line where they appear
/// within the limits is dropped.
#[derive(Clone)]
pub(crate) struct NegativeFilter {
    pub(crate) prepared: std::sync::Arc<PreparedQueryGroups>,
    pub(crate) max_word_distance: usize,
    pub(crate) require_ordered: bool,
    /// Otzaria's proximity: replaces the two FtsLib limits above.
    pub(crate) proximity: Option<Proximity>,
    /// Vocalized (see [`ExcludeSpec::vocalized`](crate::ExcludeSpec::vocalized)): only a line carrying a
    /// mark can be excluded.
    pub(crate) vocalized: bool,
    /// A required quoted phrase (`SearchRequest::required_phrases`), not a
    /// negative: the line is dropped when it does NOT carry it.
    pub(crate) required: bool,
}

impl NegativeFilter {
    /// True when `text` carries the excluded words within the limits.
    /// Reads the text the locator last tokenized.
    fn excludes(&self, locator: &mut SnippetWindowLocator, min_groups: usize, map: &[u32]) -> bool {
        if let Some(proximity) = &self.proximity {
            return locator.locate_proximity_tokenized_mapped(&self.prepared, map, proximity).is_match;
        }
        // the negative always needs ALL its words, whatever the positive's mode
        locator.set_min_groups(0);
        // any occurrence set within the distance excludes (the locator's rule)
        let d = locator.locate_tokenized_passing(&self.prepared, map, self.require_ordered, 0, self.max_word_distance);
        let hit = d.is_match && d.word_distance <= self.max_word_distance;
        locator.set_min_groups(min_groups);
        hit
    }
}

impl SnippetSession {
    /// What the locate calls return for a passing hit (issues #14 / #23):
    /// [`MatchMode::BestWindow`](crate::MatchMode) (the default, the
    /// snippet window) or `AllMatches` (the whole text, `start` 0, `end` its
    /// UTF-16 length, and the marks of EVERY full occurrence of the passing
    /// matcher in the text, by the best window's occurrence rule). Which hits pass, the order and the
    /// counts do not change. All matches locates from the text (an index
    /// with positions is not read).
    pub fn set_match_mode(&mut self, mode: crate::MatchMode) {
        self.match_mode = mode;
        self.locator.set_match_mode(mode);
        self.pool.iter_mut().for_each(|l| l.set_match_mode(mode));
    }

    /// The current match mode (see [`set_match_mode`](Self::set_match_mode)).
    pub fn match_mode(&self) -> crate::MatchMode {
        self.match_mode
    }

    /// A line-regex search's snippets: the whole line is the window (never
    /// short), every match marked with the pattern's term id. None: the line
    /// does not match.
    fn line_snippets(&mut self, texts: &[&str], cancel: Option<&CancelToken>) -> Result<Vec<Option<Snippet>>> {
        let line = self.line.clone().expect("a line-regex search");
        let found = line.run(texts, cancel, |l, t| l.ranges(t))?;
        let id = if found.iter().any(|r| !r.is_empty()) { self.terms.id_of(&line.term) } else { 0 };
        Ok(found
            .into_iter()
            .zip(texts)
            .map(|(ranges, text)| {
                if ranges.is_empty() {
                    return None;
                }
                let mut marks = Vec::with_capacity(ranges.len() * 3);
                for (s, e) in ranges {
                    marks.extend_from_slice(&[s, e - s, id]);
                }
                Some(Snippet {
                    score: 0,
                    word_distance: 0,
                    window_word_count: usize::MAX,
                    start: 0,
                    end: text.encode_utf16().count(),
                    marks,
                    flags: 0,
                    break_at: None,
                    window_terms: Vec::new(),
                })
            })
            .collect())
    }

    /// The session of a line-regex search (`_regex::line::library`).
    pub(crate) fn for_line_regex(line: LineSearch, context_words: usize, keep_marks: bool, cancel: Option<CancelToken>) -> SnippetSession {
        let locator = if keep_marks {
            SnippetWindowLocator::keeping_marks(context_words)
        } else {
            SnippetWindowLocator::new(context_words)
        };
        SnippetSession {
            matchers: Vec::new(),
            original_group_count: 0,
            require_ordered: false,
            max_word_distance: usize::MAX,
            min_groups: 0,
            context_words,
            keep_marks,
            negative: Vec::new(),
            terms: TermTable::default(),
            locator,
            pool: Vec::new(),
            count_needs_text: true,
            cancel,
            cross_line: false,
            positions: None,
            force_positions: false,
            unmarked: Default::default(),
            group_terms: Vec::new(),
            match_mode: crate::MatchMode::BestWindow,
            word_span: false,
            word_windows: false,
            line: Some(line),
        }
    }

    /// True for a line-regex search (`SearchRequest::line_regex`): each hit
    /// is a candidate its text decides; snippets mark every match.
    pub fn is_line_regex(&self) -> bool {
        self.line.is_some()
    }

    /// Locates the snippet in one matched line. None when the line does not
    /// pass (not all groups present, wrong order, too far apart, or the
    /// excluded words present).
    pub fn locate(&mut self, text: &str) -> Option<Snippet> {
        self.locate_pair(text, None)
    }

    /// [`locate`](Self::locate) for a hit whose match may continue onto the
    /// next line (`next`: that line's text, for a hit with `next_line_id`;
    /// ignored unless the search has cross-line matching on). The line
    /// alone is tried first; a cross-line snippet's offsets are into
    /// `text + "\n" + next` and its `break_at` is the `\n`'s offset.
    pub fn locate_pair(&mut self, text: &str, next: Option<&str>) -> Option<Snippet> {
        if self.line.is_some() {
            // infallible, as every search's locate: no cancel check (one text);
            // the try_ calls report a cancel
            return self.line_snippets(&[text], None).ok().and_then(|mut v| v.pop().flatten());
        }
        let next = next.filter(|_| self.cross_line);
        let (i, s) = locate_with(&self.matchers, &self.negative, &mut self.locator, (text, next))?;
        Some(self.number_marks(i, s))
    }

    /// Locates a batch of matched lines across all cores (one locator per
    /// thread; the prepared map is shared read-only), then numbers the marks'
    /// terms in document order. Same results as calling [`locate`](Self::locate)
    /// on each text in turn, term ids included. On any error (the search's
    /// cancellation, an index read error) every entry is None; use
    /// [`try_locate_many`](Self::try_locate_many) to see the error.
    pub fn locate_many(&mut self, texts: &[&str]) -> Vec<Option<Snippet>> {
        let n = texts.len();
        self.try_locate_many(texts).unwrap_or_else(|_| vec![None; n])
    }

    /// [`try_locate_many`](Self::try_locate_many) for hits given with their
    /// next line's text when they have one (see [`locate_pair`](Self::locate_pair)).
    pub fn try_locate_pairs(&mut self, texts: &[(&str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        if self.line.is_some() {
            let lines: Vec<&str> = texts.iter().map(|t| t.0).collect();
            let cancel = self.cancel.clone();
            return self.line_snippets(&lines, cancel.as_ref());
        }
        if self.matchers.is_empty() {
            return Ok(vec![None; texts.len()]);
        }
        let items: Vec<HitText<'_>> = if self.cross_line {
            texts.to_vec()
        } else {
            texts.iter().map(|&(t, _)| (t, None)).collect()
        };
        let located = self.run_many(&items, locate_with)?;
        Ok(located
            .into_iter()
            .map(|r| {
                r.map(|(i, s)| self.number_marks(i, s))
            })
            .collect())
    }

    /// [`locate_many`](Self::locate_many), stopping with
    /// [`Error::Cancelled`] when the search's token is cancelled (checked
    /// per chunk of work).
    pub fn try_locate_many(&mut self, texts: &[&str]) -> Result<Vec<Option<Snippet>>> {
        if self.line.is_some() {
            let cancel = self.cancel.clone();
            return self.line_snippets(texts, cancel.as_ref());
        }
        if self.matchers.is_empty() {
            return Ok(vec![None; texts.len()]);
        }
        // Snippets with marks still holding the query's term ORDINALS.
        let items: Vec<HitText<'_>> = texts.iter().map(|&t| (t, None)).collect();
        let located = self.run_many(&items, locate_with)?;
        // Ordinals -> search-wide term ids, in document order (deterministic).
        Ok(located
            .into_iter()
            .map(|r| {
                r.map(|(i, s)| self.number_marks(i, s))
            })
            .collect())
    }

    /// Locates a batch of hits given as their LINES: each hit is one or more
    /// `(line_id, text)` lines in document order (the matched line, and for
    /// a short window its neighbour lines), located over the non-empty texts
    /// joined by single spaces, offsets into that joined text (FtsLib's
    /// `JoinWithNeighbourLines`; one line: the line itself). Same snippets
    /// as [`try_locate_many`](Self::try_locate_many) on the joined texts.
    ///
    /// On an index with positions the matched words come from the postings
    /// (see `crate::search::snippets::from_positions`): no word of the text is hashed and the scan
    /// stops after the last word a window can use. A line the index does not
    /// hold, or a text that disagrees with its positions, is located from
    /// the text. Cross-line pairs go through
    /// [`try_locate_pairs`](Self::try_locate_pairs).
    pub fn try_locate_lines(&mut self, hits: &[HitLines<'_>]) -> Result<Vec<Option<Snippet>>> {
        let joined: Vec<std::borrow::Cow<'_, str>> = hits.iter().map(|h| join_lines(h.lines)).collect();
        // all matches needs every word of the text: the text path
        let all = self.match_mode == crate::MatchMode::AllMatches;
        if self.positions.is_none() || self.matchers.is_empty() || all || self.line.is_some() {
            let refs: Vec<&str> = joined.iter().map(|j| j.as_ref()).collect();
            return self.try_locate_many(&refs);
        }
        CancelToken::check(self.cancel.as_ref())?;
        let timing = crate::engine_timing();
        let t = std::time::Instant::now();
        let source = self.positions.as_mut().unwrap();
        // only where it should be faster (see `PositionSource::pays_off`)
        let bytes: usize = joined.iter().map(|j| j.len()).sum();
        if !self.force_positions && !source.pays_off(hits.len(), bytes) {
            if timing {
                eprintln!("  [timing] positions: {} hits, text path", hits.len());
            }
            let refs: Vec<&str> = joined.iter().map(|j| j.as_ref()).collect();
            return self.try_locate_many(&refs);
        }
        // every non-empty line, flat, with its hit
        let mut ids: Vec<(u64, Option<usize>)> = Vec::new();
        for h in hits {
            ids.extend(h.lines.iter().filter(|l| !l.1.is_empty()).map(|l| (l.0, h.hit)));
        }
        let source = self.positions.as_mut().unwrap();
        let docs = source.docs_of(&ids)?;
        let t_docs = t.elapsed().as_secs_f64() * 1000.0;
        let occurrences = source.occurrences(&docs)?;
        if timing {
            eprintln!(
                "  [timing] positions: {} lines, {} terms, docs {t_docs:.2} ms, postings {:.2} ms",
                ids.len(),
                source.terms.len(),
                t.elapsed().as_secs_f64() * 1000.0 - t_docs
            );
        }
        // per hit: its text, line starts and per-line occurrences (None: text path)
        let mut items: Vec<(&str, Option<(Vec<usize>, Vec<&[(u32, u32)]>)>)> = Vec::with_capacity(hits.len());
        let mut flat = 0;
        for (h, text) in hits.iter().zip(&joined) {
            let mut starts = Vec::new();
            let mut occ: Vec<&[(u32, u32)]> = Vec::new();
            let mut found = true;
            let mut at = 0;
            for &(_, t) in h.lines.iter().filter(|l| !l.1.is_empty()) {
                found &= docs[flat].is_some();
                starts.push(at);
                occ.push(&occurrences[flat]);
                at += t.len() + 1;
                flat += 1;
            }
            items.push((text.as_ref(), found.then_some((starts, occ))));
        }
        // `run_items` borrows the session mutably: share what it reads
        let source = self.positions.as_ref().unwrap();
        let (terms, mm, nm) = (source.terms.clone(), source.matcher_maps.clone(), source.negative_maps.clone());
        let fallbacks = source.fallbacks.clone();
        let t_run = std::time::Instant::now();
        let located = self.run_items(
            &items,
            |i| i.0.len(),
            |m, n, l, (text, positioned)| {
                if text.is_empty() {
                    return None;
                }
                let maps = TermMaps { matchers: &mm, negatives: &nm };
                match positioned {
                    Some((starts, occ)) if l.tokenize_positioned(text, starts, occ, &terms[..]) => {
                        locate_tokenized_with(m, n, l, (text, None), maps)
                    }
                    _ => {
                        fallbacks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        locate_with(m, n, l, (text, None))
                    }
                }
            },
        )?;
        if timing {
            eprintln!(
                "  [timing] positioned locate: prepare {:.2} ms, locate {:.2} ms",
                (t_run - t).as_secs_f64() * 1000.0,
                t_run.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(located
            .into_iter()
            .map(|r| {
                r.map(|(i, s)| self.number_marks(i, s))
            })
            .collect())
    }

    /// Turns word-level descriptors (see `SearchRequest::word_windows`)
    /// into final snippets: each item is a hit's [`WordWindow`], its line's
    /// text and, for a hit with `next_line_id`, the next line's text. The
    /// window is NOT searched again: the text is tokenized, the descriptor's
    /// word positions name the best window, and only the context expansion,
    /// the occurrence marks and the UTF-16 offsets are computed, by the same
    /// rules as [`try_locate_lines`](Self::try_locate_lines) (so the result
    /// equals the located snippet). An item with [`WordWindow::NONE`] (a
    /// cross-line pair) is located from its texts as
    /// [`try_locate_pairs`](Self::try_locate_pairs) does. None: the text
    /// disagrees with the positions (the line changed since indexing).
    pub fn try_finish_windows(&mut self, items: &[(WordWindow, &str, Option<&str>)]) -> Result<Vec<Option<Snippet>>> {
        let mut out = Vec::with_capacity(items.len());
        for &(w, text, next) in items {
            CancelToken::check(self.cancel.as_ref())?;
            if self.line.is_some() {
                let cancel = self.cancel.clone();
                out.push(self.line_snippets(&[text], cancel.as_ref())?.pop().flatten());
                continue;
            }
            let usable = w.is_some() && (w.matcher as usize) < self.matchers.len();
            if !usable {
                out.push(self.locate_pair(text, next));
                continue;
            }
            if text.is_empty() {
                out.push(None);
                continue;
            }
            let i = w.matcher as usize;
            if self.locator.match_mode() == super::MatchMode::AllMatches {
                self.locator.tokenize(text);
            } else {
                self.locator.tokenize_through_window(text, w.right as usize);
            }
            self.locator.force_window_positions(Some((w.left as usize, w.right as usize)));
            let located = self.matchers[i].locate(&mut self.locator, false, &[]);
            self.locator.force_window_positions(None);
            out.push(located.map(|s| self.number_marks(i, s)));
        }
        Ok(out)
    }

    /// [`try_locate_lines`](Self::try_locate_lines), every entry None on any
    /// error (the search's cancellation, an index read error); use
    /// `try_locate_lines` to see the error.
    pub fn locate_lines(&mut self, hits: &[HitLines<'_>]) -> Vec<Option<Snippet>> {
        let n = hits.len();
        self.try_locate_lines(hits).unwrap_or_else(|_| vec![None; n])
    }

    /// The token positions of the matched words that form each line's match,
    /// read from the index positions with no text (lazy: only the lines
    /// asked; nothing is computed during the search). A position is the
    /// 0-based ordinal of a token in the line's indexed text as the index
    /// tokenizer counts them (every word the tokenizer emits, the first one
    /// 0), the same numbering as [`WordWindow`] and the postings.
    ///
    /// Each entry is the sorted, distinct positions of the matched tokens of
    /// the line's best window (the window the snippets pick, tightest in
    /// word positions): for a phrase / near / distance / ordered match only
    /// the occurrences that form it; for a single-group query the one
    /// occurrence the window chose. Wildcard, prefix, fuzzy and expansion
    /// words count by the index terms their walks matched (the session's
    /// matched terms), like the snippet marks. The way of matching is the
    /// first that passes (main query, then phrase alternatives); negatives
    /// are not re-checked (the line is a hit already).
    ///
    /// None: the line is not in the index, no way of matching passes on its
    /// positions, or the match exists only across a line break (a
    /// cross-line hit: no in-line window). Err(Unsupported): the index has
    /// no positions.
    pub fn try_hit_positions(&mut self, line_ids: &[u64]) -> Result<Vec<Option<Vec<u32>>>> {
        if self.line.is_some() {
            return Err(Error::Unsupported("a line regex is decided on the line text: no hit positions".into()));
        }
        if self.matchers.is_empty() || line_ids.is_empty() {
            // nothing can match (no positions are read)
            return Ok(vec![None; line_ids.len()]);
        }
        let Some(source) = self.positions.as_mut() else {
            return Err(Error::Unsupported("hit positions need an index with positions".into()));
        };
        let lines: Vec<(u64, Option<usize>)> = line_ids.iter().map(|&id| (id, None)).collect();
        let docs = source.docs_of(&lines)?;
        let occurrences = source.occurrences(&docs)?;
        let maps = source.matcher_maps.clone();
        let mut out = Vec::with_capacity(line_ids.len());
        for (doc, o) in docs.iter().zip(&occurrences) {
            CancelToken::check(self.cancel.as_ref())?;
            if doc.is_none() || o.is_empty() {
                out.push(None);
                continue;
            }
            self.locator.tokenize_occurrences(o);
            let mut found = None;
            for (i, m) in self.matchers.iter().enumerate() {
                let map = maps.get(i).map_or(&[][..], |m| m.as_slice());
                if let Some(s) = m.locate(&mut self.locator, false, map) {
                    // after tokenize_occurrences a mark's start IS its word position
                    let window = self.locator.last_window_positions();
                    let mut p: Vec<u32> = s
                        .marks
                        .chunks_exact(3)
                        .map(|c| c[0])
                        .filter(|&pos| window.is_none_or(|(l, r)| (l..=r).contains(&(pos as usize))))
                        .collect();
                    p.sort_unstable();
                    p.dedup();
                    found = Some(p);
                    break;
                }
            }
            out.push(found);
        }
        Ok(out)
    }

    /// Each line's snippet marks as (word position, term id), in document order, read from
    /// the index positions with no text (lazy: only the lines asked): the
    /// marks [`locate`](Self::locate) gives the same line's text, numbered in
    /// the session's term table ([`take_new_terms`](Self::take_new_terms)),
    /// unmarked-only terms dropped. The window is the line's best window
    /// (tightest in word positions), its context the session's context words
    /// on each side, counted in word positions. What a host derives from which
    /// words matched and in what order (a relevance key) needs no line text.
    ///
    /// The context is counted in word positions, the text's in tokens: a word
    /// the tokenizer reads twice at one position (a paired reading: geresh /
    /// gershayim, maqaf) between the window and a mark makes the text's context
    /// reach fewer positions, and so does the snippet's character ceiling (a
    /// window wider than `SAFETY_CEILING` visible characters). The text's marks
    /// are then a run of these, around the window. None: as
    /// [`try_hit_positions`](Self::try_hit_positions). Err(Unsupported): the
    /// index has no positions.
    pub fn try_window_terms(&mut self, line_ids: &[u64]) -> Result<Vec<Option<Vec<(u32, u32)>>>> {
        if self.line.is_some() {
            return Err(Error::Unsupported("a line regex is decided on the line text: no window terms".into()));
        }
        if self.matchers.is_empty() || line_ids.is_empty() {
            return Ok(vec![None; line_ids.len()]);
        }
        let Some(source) = self.positions.as_mut() else {
            return Err(Error::Unsupported("window terms need an index with positions".into()));
        };
        let lines: Vec<(u64, Option<usize>)> = line_ids.iter().map(|&id| (id, None)).collect();
        let docs = source.docs_of(&lines)?;
        let occurrences = source.occurrences(&docs)?;
        let maps = source.matcher_maps.clone();
        let context = self.context_words;
        let mut out = Vec::with_capacity(line_ids.len());
        for (doc, o) in docs.iter().zip(&occurrences) {
            CancelToken::check(self.cancel.as_ref())?;
            if doc.is_none() || o.is_empty() {
                out.push(None);
                continue;
            }
            self.locator.tokenize_occurrences(o);
            let mut found = None;
            for i in 0..self.matchers.len() {
                let map = maps.get(i).map_or(&[][..], |m| m.as_slice());
                let Some(mut s) = self.matchers[i].locate(&mut self.locator, false, map) else { continue };
                let window = self.locator.last_window_positions();
                // the text's snippet reaches `context` words past each end of the best window: its
                // marks (and their occurrence rule) see only the words there. The same words from
                // the positions, the window kept (after tokenize_occurrences a mark's start IS its
                // word position)
                let inside = |pos: usize| window.is_none_or(|(l, r)| pos + context >= l && pos <= r + context);
                if window.is_some() {
                    let near: Vec<(u32, u32)> = o.iter().copied().filter(|&(p, _)| inside(p as usize)).collect();
                    if near.len() < o.len() {
                        self.locator.tokenize_occurrences(&near);
                        self.locator.force_window_positions(window);
                        if let Some(again) = self.matchers[i].locate(&mut self.locator, false, map) {
                            s = again;
                        }
                    }
                }
                let s = self.number_marks(i, s);
                found = Some(s.marks.chunks_exact(3).filter(|m| inside(m[0] as usize)).map(|m| (m[0], m[2])).collect());
                break;
            }
            out.push(found);
        }
        Ok(out)
    }

    /// Each hit's (segment, doc), aligned with the hits (positions index).
    pub(crate) fn set_hit_docs(&mut self, hits: &[PlacedHit], docs: Vec<(u32, DocId)>) {
        if let Some(p) = self.positions.as_mut() {
            p.hit_docs = hits.iter().zip(docs).map(|(h, (s, d))| (h.line_id, s, d)).collect();
        }
    }

    /// Benchmarks and tests: read the positions for every batch, even
    /// where the cost model expects the text path to be faster.
    #[doc(hidden)]
    pub fn force_positions(&mut self, on: bool) {
        self.force_positions = on;
    }

    /// Hits [`try_locate_lines`](Self::try_locate_lines) located from the
    /// text on a positions index (their positions could not be used).
    #[doc(hidden)]
    pub fn positioned_fallbacks(&self) -> usize {
        self.positions.as_ref().map_or(0, |p| p.fallbacks.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Lines whose index positions this search read so far through its
    /// position source: its hits' decision during the search, word windows,
    /// snippets located from the positions (not a span query's or the
    /// relevance score's own reads). 0 on an index without positions.
    #[doc(hidden)]
    pub fn positions_read(&self) -> usize {
        self.positions.as_ref().map_or(0, |p| p.reads.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// True when [`try_locate_lines`](Self::try_locate_lines) reads the
    /// matched words from the index positions.
    #[doc(hidden)]
    pub fn locates_from_positions(&self) -> bool {
        self.positions.is_some() && !self.matchers.is_empty()
    }

    /// Whether each text passes (the same test as [`locate`](Self::locate)
    /// returning Some), across all cores; the term table is not touched.
    /// Each hit comes with its next line's text when it has one.
    pub fn passes_pairs(&mut self, texts: &[(&str, Option<&str>)]) -> Result<Vec<bool>> {
        if let Some(line) = self.line.clone() {
            let lines: Vec<&str> = texts.iter().map(|t| t.0).collect();
            return line.run(&lines, self.cancel.as_ref(), |l, t| l.passes(t));
        }
        if self.matchers.is_empty() {
            return Ok(vec![false; texts.len()]);
        }
        let items: Vec<HitText<'_>> = if self.cross_line {
            texts.to_vec()
        } else {
            texts.iter().map(|&(t, _)| (t, None)).collect()
        };
        self.run_many(&items, |m, n, l, t| {
            // only whether it passes: no window's words are gathered
            l.set_window_terms(false);
            let passes = locate_with(m, n, l, t).is_some();
            l.set_window_terms(true);
            passes
        })
    }

    /// Matcher `i`'s snippet with its marks' and window words' term ordinals
    /// numbered as search-wide term ids, those of unmarked-only terms dropped.
    fn number_marks(&mut self, i: usize, mut s: Snippet) -> Snippet {
        self.number_terms(i, &mut s.marks, 3);
        self.number_terms(i, &mut s.window_terms, 1);
        s
    }

    /// Matcher `i`'s term ordinals at the end of each `stride` values of
    /// `items` numbered as search-wide term ids, the entries of unmarked-only
    /// terms dropped.
    fn number_terms(&mut self, i: usize, items: &mut Vec<u32>, stride: usize) {
        let prepared = &self.matchers[i].prepared;
        let table = &mut self.terms;
        if table.mark_ids.len() <= i {
            table.mark_ids.resize_with(i + 1, Vec::new);
        }
        let mut ids = std::mem::take(&mut table.mark_ids[i]);
        if ids.len() < prepared.term_count() {
            ids.resize(prepared.term_count(), MARK_UNSET);
        }
        let mut dropped = false;
        for m in items.chunks_exact_mut(stride) {
            let ordinal = m[stride - 1] as usize;
            if ids[ordinal] == MARK_UNSET {
                let term = prepared.term_shared(ordinal);
                ids[ordinal] = if self.unmarked.contains(term.as_str()) { MARK_DROPPED } else { table.id_of(term) };
            }
            m[stride - 1] = ids[ordinal];
            dropped |= ids[ordinal] == MARK_DROPPED;
        }
        table.mark_ids[i] = ids;
        if dropped {
            let mut kept = Vec::with_capacity(items.len());
            for m in items.chunks_exact(stride) {
                if m[stride - 1] != MARK_DROPPED {
                    kept.extend_from_slice(m);
                }
            }
            *items = kept;
        }
    }

    /// A kept descriptor's words ([`HitWindows`]) as search-wide term ids.
    pub(crate) fn window_term_ids(&mut self, window: WordWindow, words: &[u32]) -> Vec<u32> {
        let mut ids = words.to_vec();
        if window.is_some() {
            self.number_terms(window.matcher as usize, &mut ids, 1);
        }
        ids
    }

    /// True when an exact count needs the hits' texts (see
    /// [`SearchResult::count_batch`](crate::SearchResult::count_batch)); false when every hit passes.
    pub fn count_needs_text(&self) -> bool {
        self.count_needs_text
    }

    /// Runs `f` on every text, in parallel for large batches (one locator
    /// per worker, kept across calls), results in input order. Stops with
    /// [`Error::Cancelled`] when the token is cancelled (checked per chunk).
    fn run_many<T: Send>(
        &mut self,
        texts: &[HitText<'_>],
        f: impl Fn(&[Matcher], &[NegativeFilter], &mut SnippetWindowLocator, HitText<'_>) -> T + Sync,
    ) -> Result<Vec<T>> {
        let size = |t: &HitText<'_>| t.0.len() + t.1.map_or(0, str::len);
        self.run_items(texts, size, |m, n, l, &t| f(m, n, l, t))
    }

    /// [`run_many`](Self::run_many) over any items, `size` giving each
    /// one's work in bytes.
    fn run_items<I: Sync, T: Send>(
        &mut self,
        texts: &[I],
        size: impl Fn(&I) -> usize,
        f: impl Fn(&[Matcher], &[NegativeFilter], &mut SnippetWindowLocator, &I) -> T + Sync,
    ) -> Result<Vec<T>> {
        let cancel = self.cancel.as_ref();
        CancelToken::check(cancel)?;
        let matchers = &self.matchers;
        let negative = self.negative.as_slice();
        let total: usize = texts.iter().map(&size).sum();
        let threads = crate::search::searcher::pool::search_pool().current_num_threads().min(texts.len().max(1));
        let mut located: Vec<T> = Vec::with_capacity(texts.len());
        // a small batch runs on the caller's thread (searcher::pool::PARALLEL_MIN_BYTES)
        if threads <= 1 || !crate::search::searcher::pool::parallel(total, crate::search::searcher::pool::PARALLEL_MIN_BYTES) {
            for t in texts {
                located.push(f(matchers, negative, &mut self.locator, t));
            }
            CancelToken::check(cancel)?;
        } else {
            // Work is split by BYTES, not by text count: locate cost is linear
            // in the text length, and count-based chunks left one thread with
            // the long lines. Contiguous chunks of ~1/8 of a thread's share are
            // handed out through an atomic counter (dynamic balancing), and
            // their results are reassembled by chunk index, so the output
            // order — and with it the term-id numbering below — is exactly
            // the sequential one.
            let target = (total / (threads * 8)).max(1);
            let mut bounds = vec![0usize];
            let mut acc = 0usize;
            for (i, t) in texts.iter().enumerate() {
                acc += size(t);
                if acc >= target && i + 1 < texts.len() {
                    bounds.push(i + 1);
                    acc = 0;
                }
            }
            bounds.push(texts.len());
            let chunks = bounds.len() - 1;
            let next = std::sync::atomic::AtomicUsize::new(0);
            // Locators are kept across calls (one per worker): their scratch
            // buffers are already grown, so a batch allocates nothing per line.
            let (context, keep_marks, parts) = (self.context_words, self.keep_marks, self.locator.reads_parts());
            while self.pool.len() < threads {
                let mut locator = if keep_marks {
                    SnippetWindowLocator::keeping_marks(context)
                } else {
                    SnippetWindowLocator::new(context)
                }
                .reading_parts(parts);
                locator.set_match_mode(self.match_mode);
                locator.set_word_span(self.word_span);
                self.pool.push(locator);
            }
            let mut parts: Vec<Option<Vec<T>>> = (0..chunks).map(|_| None).collect();
            let mut done: Vec<Vec<(usize, Vec<T>)>> = (0..threads).map(|_| Vec::new()).collect();
            let f = &f;
            // the persistent search pool: one task per locator, chunks taken
            // from the shared counter
            crate::search::searcher::pool::search_pool().scope(|scope| {
                let (bounds, next) = (&bounds, &next);
                for (locator, done) in self.pool[..threads].iter_mut().zip(done.iter_mut()) {
                    scope.spawn(move |_| loop {
                        let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if c >= chunks || cancel.is_some_and(|t| t.is_cancelled()) {
                            break;
                        }
                        let part = &texts[bounds[c]..bounds[c + 1]];
                        let res: Vec<_> = part.iter().map(|t| f(matchers, negative, locator, t)).collect();
                        done.push((c, res));
                    });
                }
            });
            for (c, res) in done.into_iter().flatten() {
                parts[c] = Some(res);
            }
            for p in parts {
                // a chunk left undone: the token was cancelled
                located.extend(p.ok_or(Error::Cancelled)?);
            }
        }
        Ok(located)
    }

    /// A passing descriptor as a Snippet whose marks carry term ordinals.
    fn raw(d: crate::SnippetDescriptor<'_>, max_word_distance: usize) -> Option<Snippet> {
        if !d.is_match || d.word_distance > max_word_distance {
            return None;
        }
        Some(Snippet {
            score: d.score,
            word_distance: d.word_distance,
            window_word_count: d.window_word_count,
            start: d.snap_start,
            end: d.snap_end,
            marks: d.mark_ranges.iter().map(|&v| v as u32).collect(),
            flags: (if d.leading_ellipsis { SNIPPET_FLAG_LEADING_ELLIPSIS } else { 0 })
                | (if d.trailing_ellipsis { SNIPPET_FLAG_TRAILING_ELLIPSIS } else { 0 }),
            break_at: None,
            window_terms: d.window_terms.to_vec(),
        })
    }

    /// Words of context per side this session uses.
    pub fn context_words(&self) -> usize {
        self.context_words
    }

    /// True when the index keeps marks (the session's tokenizer does too).
    pub fn keeps_marks(&self) -> bool {
        self.keep_marks
    }

    /// Terms added to the term table since the previous call, in id order.
    pub fn take_new_terms(&mut self) -> Vec<MatchedTerm> {
        let fresh = self.terms.terms[self.terms.sent..].to_vec();
        self.terms.sent = self.terms.terms.len();
        fresh
    }

    /// Every term so far, by id.
    pub fn all_terms(&self) -> &[MatchedTerm] {
        &self.terms.terms
    }

    /// The index terms each of the request's groups matched (the walks'
    /// `MatchedTermsSink` sets), aligned with `SearchRequest::groups`: a
    /// group that was not searched or matched nothing has an empty list.
    /// Always one list per group (all empty when the search returned before the
    /// main query's terms were read); empty for a line-regex search.
    pub fn group_terms(&self) -> &[SlotTerms] {
        &self.group_terms
    }

    /// Every group's matched words, in query order (skipped slots absent).
    pub fn group_count(&self) -> usize {
        self.matchers.first().map(|m| m.prepared.group_count()).unwrap_or(0)
    }
}
}
