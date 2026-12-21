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
//! Sections: [`query_groups`] (the prepared query: term -> group map),
//! [`from_positions`] (snippets located from the index positions).

use crate::results::snippets::query_groups::PreparedQueryGroups;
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
/// earliest) that satisfies the rule, so the snippet always shows a valid
/// occurrence; marks are the tokens of every full occurrence (this rule)
/// inside the expanded window (issue #4).
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// spanning the fewest WORD positions, the earliest on a tie: the rule an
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
            crate::tokenizer::html_tokenizer::scan_with(text, keep, |word, span| {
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
                run.iter().for_each(|&v| mask[v] = true);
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
        // the last position a window or its context can use, in the last
        // line holding an occurrence (one more word keeps the end exact)
        let limit = last_line.map(|k| occurrences[k].last().unwrap().0 as usize + ctx + 1);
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
            !(Some(k) == last_line && limit.is_some_and(|l| local > l))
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
            ..
        } = self;
        let brk = *break_token;
        let forced = forced_window.take();
        *last_window = None;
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
        let ordered_best = if ordered {
            ordered_cover_window(sub.0, sub.1, prepared, brk_s, marks, *word_span, pos_limit)
                .or_else(|| {
                    if pos_limit == usize::MAX {
                        None
                    } else {
                        ordered_cover_window(sub.0, sub.1, prepared, brk_s, marks, *word_span, usize::MAX)
                    }
                })
                .map(shift)
        } else {
            None
        };
        let (i_left, i_right, score) = match ordered_best {
            Some(w) => w,
            None => {
                let mut w = find_window(sub.0, sub.1, prepared, group_count, required, brk_s, *word_span, pos_limit);
                if w.2 == usize::MAX && pos_limit != usize::MAX {
                    w = find_window(sub.0, sub.1, prepared, group_count, required, brk_s, *word_span, usize::MAX);
                }
                shift(w)
            }
        };
        if score == usize::MAX {
            return SnippetDescriptor::NO_MATCH;
        }
        *last_window = Some((tokens[i_left].position, tokens[i_right].position));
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
            ..
        } = self;
        let brk = *break_token;
        let forced = forced_window.take();
        *last_window = None;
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
        let found = match proximity {
            Proximity::Ordered { gaps } => ordered_window(sub.0, sub.1, prepared, gaps, brk_s, scratch, *word_span),
            Proximity::AnyOrder { max_span } => any_order_window(sub.0, sub.1, prepared, *max_span as usize, brk_s, scratch, *word_span),
        }
        .map(|w| (w.0 + off, w.1 + off, w.2));
        let Some((i_left, i_right, score)) = found else {
            return SnippetDescriptor::NO_MATCH;
        };
        *last_window = Some((tokens[i_left].position, tokens[i_right].position));
        // Marks: only the tokens of full occurrences (issue #4).
        let rule = match proximity {
            Proximity::Ordered { gaps } => MarkRule::Ordered(gaps),
            Proximity::AnyOrder { max_span } => MarkRule::AnyOrder(*max_span as usize),
        };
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
/// first to its last token. Ties keep the earliest window either way.
#[inline]
fn span_of(tokens: &[TextToken], l: usize, r: usize, word: bool) -> usize {
    if word {
        tokens[r].position - tokens[l].position
    } else {
        tokens[r].utf16_end - tokens[l].utf16_start
    }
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
) -> (usize, usize, usize) {
    // Only windows within the position limit (word distance) compete.
    let within = |l: usize, r: usize| tokens[r].position - tokens[l].position <= max_pos_span;
    let all_groups = prepared.group_count();
    if group_count.len() < all_groups {
        group_count.resize(all_groups * 2, 0);
    }
    group_count[..all_groups].fill(0);

    let mut covered = 0usize;
    let (mut best_i_left, mut best_i_right, mut best_score) = (usize::MAX, usize::MAX, usize::MAX);
    let mut l = 0usize;
    let last_left_term = match brk {
        Some(b) => match (0..b.min(tokens.len())).rev().find(|&t| ordinals[t] != NO_TERM) {
            Some(t) => Some(t),
            None => return (best_i_left, best_i_right, best_score),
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
            if brk.is_none() && span < best_score && within(l, r) {
                best_score = span;
                best_i_left = l;
                best_i_right = r;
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
                if span < best_score && within(x, r) {
                    best_score = span;
                    best_i_left = x;
                    best_i_right = r;
                }
            }
        }
    }

    (best_i_left, best_i_right, best_score)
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
    let mut best: Option<(usize, usize, usize)> = None;
    for &(end, start) in chain.iter() {
        if brk.is_some_and(|b| end < b) {
            continue;
        }
        let span = span_of(tokens, start, end, word);
        if best.is_none_or(|b| span < b.2) {
            best = Some((start, end, span));
        }
    }
    best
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
        return any_order_window_on(tokens, &groups_of, k, max_span, brk, scratch, word);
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
    let (l, r, span) = any_order_window_on(&merged, &|t: usize| groups[t].as_slice(), k, max_span, mbrk, scratch, word)?;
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
    let mut best: Option<(usize, usize, usize)> = None;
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
        let span = span_of(tokens, x, r, word);
        if best.is_none_or(|b| span < b.2) {
            best = Some((x, r, span));
        }
    }
    best
}

const FREE: usize = usize::MAX;

/// FtsLib in order: the tightest (i_left, i_right, char span) window holding
/// one token per group in query order, the slots in strictly increasing
/// positions (a token in one slot), the earliest on a tie. The two readings
/// of a paired reading share one position (one word slot) and never chain,
/// in both flavours and as Otzaria's positions: the rule reads positions
/// only, the same on the text and on the index positions. Per group the
/// latest chain start so far; a chain ending at a token of the last group
/// starts there. Cross-line (`brk`): the chain starts on the first line and
/// ends on the next. None without one. `word` only picks the span measure
/// (see [`span_of`]).
#[inline(never)]
fn ordered_cover_window(
    tokens: &[TextToken],
    ordinals: &[u32],
    prepared: &PreparedQueryGroups,
    brk: Option<usize>,
    sc: &mut MarkScratch,
    word: bool,
    max_pos_span: usize,
) -> Option<(usize, usize, usize)> {
    let k = prepared.group_count();
    let MarkScratch { last, starts, ends: pending, .. } = sc;
    last.clear();
    last.resize(k, FREE);
    pending.clear();
    let mut at = usize::MAX; // the position whose chain starts are pending
    let mut best: Option<(usize, usize, usize)> = None;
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
                    let span = span_of(tokens, v, t, word);
                    if best.is_none_or(|b| span < b.2) && tokens[t].position - tokens[v].position <= max_pos_span {
                        best = Some((v, t, span));
                    }
                }
            } else {
                pending.extend([g, v]);
            }
        }
    }
    best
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

use std::collections::HashMap;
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
    pub terms: Arc<[String]>,
    /// Per matcher: term id -> ordinal in its prepared groups (or NONE).
    pub matcher_maps: Arc<[Vec<u32>]>,
    /// Per negative filter, the same.
    pub negative_maps: Arc<[Vec<u32>]>,
    /// Each hit's (line id, segment, doc), aligned with the hits.
    pub hit_docs: Vec<(u64, u32, DocId)>,
    /// Hits located from the text because their positions could not be
    /// used (a line not in the index, a text that disagrees with them).
    pub fallbacks: Arc<std::sync::atomic::AtomicUsize>,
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
        let mut ids: HashMap<&str, u32> = HashMap::new();
        let mut terms: Vec<String> = Vec::new();
        for p in matchers.iter().chain(&negatives) {
            for o in 0..p.term_count() {
                let t = p.term_at(o);
                if !ids.contains_key(t) {
                    ids.insert(t, terms.len() as u32);
                    terms.push(t.to_string());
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
            let threads = crate::worker_pools::search_pool().current_num_threads();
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
                crate::worker_pools::search_pool()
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

use std::collections::HashMap;

use rustc_hash::FxHashMap;

/// One query term: its ordinal (0..term_count, first-seen order over the
/// groups) and the indices of every group that contains it.
#[derive(Debug, Clone)]
pub struct PreparedTerm {
    /// Position in the first-seen term list; what a mark's term ordinal means.
    pub ordinal: usize,
    /// Every group (AND slot) this term satisfies.
    pub groups: Vec<usize>,
}

/// Frozen term→group map for one query. Safe to share across threads.
#[derive(Debug, Clone)]
pub struct PreparedQueryGroups {
    /// FxHash: the snippet locator probes this once per token of every
    /// located line, so hashing speed matters; the map is built from query
    /// terms only (no untrusted-key DoS concern). Lookup results are the same
    /// as with any hasher.
    term_to_groups: FxHashMap<String, PreparedTerm>,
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
    /// Each term's groups by ordinal (a copy of `term_to_groups`' values),
    /// so a caller holding an ordinal reads them without hashing.
    groups_by_ordinal: Vec<Vec<usize>>,
    terms: Vec<String>,
    group_count: usize,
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
        let mut building: Vec<(String, Vec<usize>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for (gi, group) in query_groups.iter().enumerate() {
            for term in group.as_ref() {
                let slot = Self::slot_for(term.as_ref(), &mut building, &mut index);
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
        let mut building: Vec<(String, Vec<usize>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for (g, term) in query_terms.iter().enumerate() {
            let slot = Self::slot_for(term.as_ref(), &mut building, &mut index);
            building[slot].1.push(g);
        }
        Self::freeze(building, query_terms.len())
    }

    /// Literal terms for find in an open text
    /// ([`SnippetWindowLocator::find_all_matches`](crate::SnippetWindowLocator::find_all_matches)):
    /// every word of `words` as the line scanner normalizes it (`keep_marks`:
    /// as a marks-keeping locator does), in order, each its own group; with
    /// `ignore_quotes` its quotes removed (a word left with none is dropped).
    pub fn from_text_words<T: AsRef<str>>(words: &[T], keep_marks: bool, ignore_quotes: bool) -> PreparedQueryGroups {
        let mut terms: Vec<String> = Vec::new();
        for w in words {
            crate::tokenizer::html_tokenizer::scan_with(w.as_ref(), keep_marks, |term, _| {
                let term: String = if ignore_quotes {
                    term.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect()
                } else {
                    term.to_string()
                };
                if !term.is_empty() {
                    terms.push(term);
                }
            });
        }
        Self::from_literal_terms(&terms)
    }

    fn slot_for(
        term: &str,
        building: &mut Vec<(String, Vec<usize>)>,
        index: &mut HashMap<String, usize>,
    ) -> usize {
        if let Some(&i) = index.get(term) {
            return i;
        }
        index.insert(term.to_string(), building.len());
        building.push((term.to_string(), Vec::with_capacity(1)));
        building.len() - 1
    }

    fn freeze(building: Vec<(String, Vec<usize>)>, group_count: usize) -> PreparedQueryGroups {
        let mut term_to_groups = FxHashMap::default();
        term_to_groups.reserve(building.len());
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
            groups_by_ordinal.push(groups.clone());
            term_to_groups.insert(term, PreparedTerm { ordinal, groups });
        }
        PreparedQueryGroups {
            term_to_groups,
            len_mask,
            second_byte,
            last_byte,
            has_empty,
            groups_by_ordinal,
            terms,
            group_count,
        }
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

    /// The term's ordinal and groups, or None when it is not part of the
    /// query. Allocation-free: probes the map by `&str`.
    pub fn get(&self, term: &str) -> Option<&PreparedTerm> {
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
        self.term_to_groups.get(term)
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
