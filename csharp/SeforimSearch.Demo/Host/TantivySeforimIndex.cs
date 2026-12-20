using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Threading;
using SeforimSearch.Demo.SeforimDbFullTextSearch;
using SeforimSearch.Engine;

namespace SeforimSearch.Demo.Host
{
    /// <summary>
    /// The engine handle a search's results share: the native session (snippet
    /// state) plus its term list. Locates are serialized (the session is not
    /// thread-safe); batch locates run multi-core inside the engine.
    /// </summary>
    /// <summary>Opt-in host-stage counters (SEFORIM_HOST_TIMING): time spent in the
    /// engine's snippet locate, split into batch locates and single-text locates (one
    /// text or hit at a time), with call counts. Diagnostic only.</summary>
    public static class HostTiming
    {
        public static readonly bool Enabled =
            !string.IsNullOrEmpty(Environment.GetEnvironmentVariable("SEFORIM_HOST_TIMING"));
        public static long BatchTicks, BatchCalls, BatchTexts, SingleTicks, SingleCalls;

        public static void Reset() { BatchTicks = BatchCalls = BatchTexts = SingleTicks = SingleCalls = 0; }

        public static string Report() =>
            $"[host] locate batches: {BatchCalls} calls, {BatchTexts} texts, {BatchTicks * 1000.0 / System.Diagnostics.Stopwatch.Frequency:F0} ms; " +
            $"single locates: {SingleCalls} calls, {SingleTicks * 1000.0 / System.Diagnostics.Stopwatch.Frequency:F0} ms";
    }

    internal sealed class SearchSessionRef : IDisposable
    {
        private readonly SearchSession _session;
        private readonly List<string> _terms = new List<string>();
        private readonly object _lock = new object();

        public SearchSessionRef(SearchSession session) { _session = session; }

        public SearchSession Session => _session;

        public string TermAt(int id)
        {
            lock (_lock) return id >= 0 && id < _terms.Count ? _terms[id] : string.Empty;
        }

        public Snippet?[] LocateBatch(IReadOnlyList<string> texts)
        {
            lock (_lock)
            {
                long t0 = HostTiming.Enabled ? System.Diagnostics.Stopwatch.GetTimestamp() : 0;
                var located = _session.LocateBatch(texts);
                _terms.AddRange(_session.TakeNewTerms());
                if (HostTiming.Enabled)
                {
                    long dt = System.Diagnostics.Stopwatch.GetTimestamp() - t0;
                    if (texts.Count == 1) { HostTiming.SingleTicks += dt; HostTiming.SingleCalls++; }
                    else { HostTiming.BatchTicks += dt; HostTiming.BatchCalls++; HostTiming.BatchTexts += texts.Count; }
                }
                return located;
            }
        }

        /// <summary><see cref="SearchSession.GetWordWindows"/>: hits' word-level descriptors.</summary>
        public WordWindow[] GetWordWindows(long offset, int count)
        {
            lock (_lock) return _session.GetWordWindows(offset, count);
        }

        /// <summary><see cref="SearchSession.FinishWindows"/>: word-level descriptors plus the
        /// line texts -> snippets, no window search; new matched terms are recorded.</summary>
        public Snippet?[] FinishWindows(IReadOnlyList<WordWindow> windows, IReadOnlyList<string> texts)
        {
            lock (_lock)
            {
                var finished = _session.FinishWindows(windows, texts);
                _terms.AddRange(_session.TakeNewTerms());
                return finished;
            }
        }

        /// <summary><see cref="SearchSession.LocateLines"/> (hits given as their lines).</summary>
        public Snippet?[] LocateLines(IReadOnlyList<HitLines> hits)
        {
            lock (_lock)
            {
                long t0 = HostTiming.Enabled ? System.Diagnostics.Stopwatch.GetTimestamp() : 0;
                var located = _session.LocateLines(hits);
                _terms.AddRange(_session.TakeNewTerms());
                if (HostTiming.Enabled)
                {
                    long dt = System.Diagnostics.Stopwatch.GetTimestamp() - t0;
                    if (hits.Count == 1) { HostTiming.SingleTicks += dt; HostTiming.SingleCalls++; }
                    else { HostTiming.BatchTicks += dt; HostTiming.BatchCalls++; HostTiming.BatchTexts += hits.Count; }
                }
                return located;
            }
        }

        public void Dispose() => _session.Dispose();
    }

    /// <summary>Search settings FtsLib's engine did not take but this one applies
    /// while locating (FtsLib filtered them in Core; Core's checks stay harmless).</summary>
    public sealed class TantivySearchOptions
    {
        /// <summary>Otzaria's per-word options (prefixes, suffixes, ktiv, nikud…).
        /// IgnoreQuotes defaults ON here: FtsLib always matched רשי ↔ רש"י.</summary>
        /// KtivRules defaults to FtsLib's KetivExpander rules here (FtsLib's expandKetiv).
        public WalkOptions WordOptions { get; set; } = new WalkOptions { IgnoreQuotes = true, KtivRules = KtivRules.FtsLib };

        /// <summary>מרחק בין מילים. Null = no limit.</summary>
        public int? MaxWordDistance { get; set; }

        public bool RequireOrdered { get; set; }

        public int ContextWords { get; set; } = TantivySeforimIndex.DefaultContextWords;

        /// <summary>Expansion cap per query word, one cap across all segments (null: 2000,
        /// FtsLib's; 0: uncapped). Whether it was hit: SearchInfo.Truncated.</summary>
        public int? MaxExpandedTerms { get; set; }
    }

    /// <summary>
    /// The tantivy engine behind the full-text search, shaped like FtsLib's
    /// Fts5SeforimIndex: Search streams SearchResults in catalog order with their
    /// content fetched in the caller's batch plan; LocateSnippetWindow returns
    /// SnippetDescriptors; BuildLines
    /// builds or resumes the index from the corpus.
    /// </summary>
    public sealed partial class TantivySeforimIndex : IDisposable
    {
        /// <summary>The file whose presence means a searchable index.</summary>
        public const string IndexFileName = "meta.json";

        public const int DefaultContextWords = 8;

        /// <summary>Bumped when the indexing pipeline changes; part of the provenance stamp.</summary>
        public const string IndexFormatVersion = "tantivy22"; // 22: the index runs on the schema its host declared (schema_spec.json beside it; an index without one does not open); 21: the `section_id` column holds Otzaria's section (a new section at each heading line, keyed by the opening line's id; a footnote takes its anchor line's), computed by the engine, no TOC entry; 20: per-line `line_check` column (Otzaria lineCheck, CRC-32 of the prepared line, written with the book rows; this host gives none); 19: per-line `line_hash` and per-book `text_hash` columns (Otzaria lineHash / textHash; this host gives no book rows: line hashes from the line text); 18: per-line `chunk_key` column (semantic resolver, issue #18; this host sets no keys); 17: a one-letter <sup> / <sub> between letters is transparent without a mark (presentation forms count; bidi / CGJ / inline tags skipped); a footnote-marker tag always splits, issue #37; 16: 64-bit notes ids (R = 2^52), issue #13; 15: a line flag for a word too long to be a term (a line regex always reads the line), issue #15; 14: footnotes (line_note) indexed as virtual notes books, issue #13; 13: catalog order (= position) counts a base text by the isBaseBook flag only (no title-equals-folder rule; issue #6); 12: a <sup> holding a vocalized Hebrew letter mid-word is transparent (the word continues through it); a keep_marks term drops U+034F (combining grapheme joiner); 11: doc order = catalog order (index sorted by position; search skips its sort on the merged segment); 10: an unterminated '<' is a plain separator (the rest of the line is indexed, as Otzaria); per-line content edges (line_first / line_last, edge-enumerator flags) replace the word count, so cross-line matching skips enumerators like (x) {x} (49); 9: per-line word count, line flags (headings: no cross-line phrase) and section id (TOC entry); 2: trailing quotes dropped from terms; 3: bare-minimum schema (no line_index/toc_entry_id); 5: one-letter (and 30+ letter) words indexed with positions; 6: FtsLib word model = Otzaria's (digit runs are words, ב5 one word); 7: Otzaria's remaining tokenizer rules (. [ ] bidi chars join, no script split, geresh kept as ', trailing geresh, quote and presentation-form folding, paired readings share a position, a term of 128 bytes or more not indexed); 8: a keep_marks index keeps marks in canonical order, flags the lines carrying a mark, measures the 128-byte limit without marks

        private readonly string _indexPath;
        private readonly Func<SeforimDbFtsCorpus> _openCorpus;
        private readonly SeforimDbSqliteDataSource _source;
        private SeforimIndex? _index;
        private readonly object _openLock = new object();

        /// <param name="source">seforim.db as the host reads it (the host layer holds no SQL of its own).</param>
        public TantivySeforimIndex(string indexPath, SeforimDbSqliteDataSource source)
        {
            _indexPath = indexPath ?? throw new ArgumentNullException(nameof(indexPath));
            _source = source ?? throw new ArgumentNullException(nameof(source));
            _openCorpus = source.OpenCorpus;
        }

        /// <summary>The index keeps word positions: hits and their windows are decided during
        /// the search (word-level descriptors), texts are read only for display.</summary>
        public bool HasPositions => Engine().GetInfo().Positions;

        public bool IsBuilt => SeforimIndex.Exists(_indexPath) && (ReadBuildState()?.Complete ?? false);

        private SeforimIndex Engine()
        {
            lock (_openLock)
                return _index ??= SeforimIndex.Open(_indexPath);
        }

        // ── Search ────────────────────────────────────────────────────

        /// <summary>
        /// Every matching line in catalog order, its content fetched from the
        /// corpus in batches of <paramref name="batchSizeAt"/>. Results are lazy:
        /// stop enumerating to stop. Each result carries the search's snippet state.
        /// </summary>
        public IEnumerable<SearchResult> Search(string query, TantivySearchOptions? options = null,
                                                CancellationToken ct = default, Action<string>? onStage = null,
                                                Func<int, int>? batchSizeAt = null, bool withPlacement = true,
                                                long afterPosition = 0)
        {
            if (!SeforimIndex.Exists(_indexPath)) yield break;
            options ??= new TantivySearchOptions();
            if (string.IsNullOrWhiteSpace(query)) yield break;
            // The engine parses the query (FtsLib's QueryParser rules) and builds
            // one walk per word with these options.
            var request = ToRequest(query, options);
            // An index with positions decides every hit AND its window during the search
            // (issue #21): keep the window as a word-level descriptor, so no text is read here;
            // the page finishes it with the text of the rows it shows.
            bool positions = Engine().GetInfo().Positions;
            request.WordWindows = positions;
            // Resume (FtsLib's afterPosition: rowid > position, 0 = from the start). FtsLib's
            // positions start at 1 and the engine's at 0 (same order), so FtsLib's position p
            // is the engine's p - 1; the engine bounds the hits while collecting.
            if (afterPosition > 0) request.AfterPosition = afterPosition - 1;

            onStage?.Invoke("search");
            // NOT disposed with the enumeration: results outlive it (Core snippets the
            // last batch after the loop ends), as FtsLib's results carried their own
            // prepared state. The native session is freed when the last result holding
            // it is collected (SafeHandle).
            var session = new SearchSessionRef(Engine().Search(request)); // no ct: the session outlives the enumeration (FtsLib-shaped locates never throw)
            using var corpus = _openCorpus();
            batchSizeAt ??= _ => 256;

            long offset = 0;
            int batchIndex = 0;
            bool firstFetch = true;
            while (offset < session.Session.HitCount)
            {
                ct.ThrowIfCancellationRequested();
                int size = batchSizeAt(batchIndex++);
                PlacedHit[] hits = session.Session.GetHits(offset, size);
                long first = offset;
                offset += hits.Length;
                if (hits.Length == 0) break;

                if (firstFetch) { onStage?.Invoke("fetch"); firstFetch = false; }
                var windows = positions ? session.GetWordWindows(first, hits.Length) : Array.Empty<WordWindow>();
                if (windows.Length == hits.Length)
                {
                    // decided with their windows: no text read (a cross-line pair, which has
                    // no descriptor, does not occur here: this host never asks cross-line)
                    for (int i = 0; i < hits.Length; i++)
                        yield return new SearchResult(hits[i].LineId, string.Empty,
                            new FtsDocumentPlacement(hits[i].BookId, 0), session, first + i) { Window = windows[i] };
                    continue;
                }
                var ids = new long[hits.Length];
                for (int i = 0; i < hits.Length; i++) ids[i] = hits[i].LineId;
                // withPlacement: false = the text only (all the locate reads); the placement
                // carries just the book id the index already returned, and the caller reads
                // the rest for the hits it keeps (FtsLib's Search(withPlacement) contract).
                var byId = new Dictionary<long, (string Text, FtsDocumentPlacement Placement)>(hits.Length);
                if (withPlacement)
                    foreach (var (id, text, placement) in corpus.FetchPlacedDocuments(ids))
                        byId[id] = (text, placement);
                else
                {
                    var bookOf = new Dictionary<long, long>(hits.Length);
                    foreach (var h in hits) bookOf[h.LineId] = h.BookId;
                    foreach (var (id, text, _) in corpus.FetchDocuments(ids))
                        byId[id] = (text, new FtsDocumentPlacement(bookOf[id], 0));
                }

                for (int i = 0; i < ids.Length; i++)
                {
                    long id = ids[i];
                    if (!byId.TryGetValue(id, out var row)) continue; // line gone from the DB
                    yield return new SearchResult(id, row.Text, row.Placement, session, first + i);
                }
            }
        }

        /// <summary>The engine request for a query and this host layer's options.</summary>
        private static SearchOptions ToRequest(string query, TantivySearchOptions options)
        {
            var w = options.WordOptions ?? new WalkOptions();
            // appendix H: the engine takes words + flags; FtsLib's syntax is parsed here
            var request = new SearchOptions(FtsQuerySyntax.Terms(query))
            {
                GrammarPrefixes = w.GrammarPrefixes,
                GrammarSuffixes = w.GrammarSuffixes,
                AramaicPrefixes = w.AramaicPrefixes,
                AramaicSuffixes = w.AramaicSuffixes,
                KtivMaleHaser = w.KtivMaleHaser,
                KtivRules = w.KtivRules,
                PartOfWord = w.PartOfWord,
                AdvancedPrefixes = w.AdvancedPrefixes,
                AdvancedSuffixes = w.AdvancedSuffixes,
                IgnoreQuotes = w.IgnoreQuotes,
                ExactQuotes = w.ExactQuotes,
                SpellingErrors = w.SpellingErrors,
                TypoMode = w.TypoMode,
                MatchNikud = w.MatchNikud,
                MatchTeamim = w.MatchTeamim,
                PrefixMaxLetters = w.PrefixMaxLetters,
                SuffixMaxLetters = w.SuffixMaxLetters,
                PartOfWordMaxLetters = w.PartOfWordMaxLetters,
                GrammarPrefixMaxLetters = w.GrammarPrefixMaxLetters,
                MaxWordDistance = options.MaxWordDistance,
                RequireOrdered = options.RequireOrdered,
                ContextWords = options.ContextWords,
                MaxExpandedTerms = options.MaxExpandedTerms,
            };
            return request;
        }

        /// <summary>
        /// Exact totals (Otzaria's count / countByBook): the lines passing every
        /// filter, in all and per book id. When the engine says no text is needed
        /// (no text-level check) the hit list is the answer and no text is read;
        /// otherwise the texts are fetched in catalog order and validated by the
        /// engine, multi-core, batch by batch (there, a line gone from the DB is not counted).
        /// </summary>
        public HitCounts CountByBook(string query, TantivySearchOptions? options = null,
                                     CancellationToken ct = default, int batchSize = 4096)
            => CountByBook(query, options, ct, batchSize, out _);

        /// <summary><see cref="CountByBook(string, TantivySearchOptions?, CancellationToken, int)"/>,
        /// also returning how the search was served (notices).</summary>
        public HitCounts CountByBook(string query, TantivySearchOptions? options, CancellationToken ct,
                                     int batchSize, out SearchInfo info)
            => CountByBook(query, options, ct, batchSize, out info, null);

        /// <summary><see cref="CountByBook(string, TantivySearchOptions?, CancellationToken, int, out SearchInfo)"/>
        /// with the search's rule for unreadable rows (issue #13): an undecodable line or note
        /// counts as empty text and is recorded in <paramref name="unreadable"/> (its count is the
        /// caller's to surface), never aborting the count. Null = a private scope (lenient, not surfaced).</summary>
        public HitCounts CountByBook(string query, TantivySearchOptions? options, CancellationToken ct,
                                     int batchSize, out SearchInfo info, SeforimDbFtsUnreadableRows? unreadable)
        {
            using var scope = (unreadable ?? new SeforimDbFtsUnreadableRows()).Enter();
            options ??= new TantivySearchOptions();
            using var session = Engine().Search(ToRequest(query, options), ct);
            info = session.GetInfo();
            if (!session.CountNeedsText) return session.GetCounts();
            using var corpus = _openCorpus();
            for (long offset = 0; offset < session.HitCount;)
            {
                ct.ThrowIfCancellationRequested();
                PlacedHit[] hits = session.GetHits(offset, batchSize);
                if (hits.Length == 0) break;
                offset += hits.Length;
                var ids = new long[hits.Length];
                for (int i = 0; i < hits.Length; i++) ids[i] = hits[i].LineId;
                var byId = new Dictionary<long, string>(hits.Length);
                foreach (var (id, text, _) in corpus.FetchDocuments(ids)) byId[id] = text;
                var texts = new string[hits.Length];
                for (int i = 0; i < ids.Length; i++) texts[i] = byId.TryGetValue(ids[i], out var t) ? t : string.Empty;
                session.CountBatch(texts);
            }
            return session.GetCounts();
        }

        // ── Snippet windows ───────────────────────────────────────────

        /// <summary>
        /// Locates a whole batch of results' snippets in one multi-core engine call.
        /// Later <see cref="LocateSnippetWindow"/> calls on these results return the
        /// located window without locating again.
        /// </summary>
        public void LocateSnippetWindows(IReadOnlyList<SearchResult> results)
        {
            if (results.Count == 0) return;
            // results of one search share one session; group defensively anyway
            var bySession = new Dictionary<SearchSessionRef, List<SearchResult>>();
            foreach (var r in results)
            {
                if (r.Window is { IsNone: false }) continue;   // decided with its window: finished for display
                if (!bySession.TryGetValue(r.Session, out var list)) bySession[r.Session] = list = new List<SearchResult>();
                list.Add(r);
            }
            foreach (var kv in bySession)
            {
                // as their lines: on a positions index the engine reads the matched words
                // from the postings (same snippets as LocateBatch on the texts)
                var hits = new HitLines[kv.Value.Count];
                for (int i = 0; i < hits.Length; i++)
                {
                    var r = kv.Value[i];
                    hits[i] = new HitLines(r.HitIndex, new[] { ((long)r.LineId, r.Content) });
                }
                var located = kv.Key.LocateLines(hits);
                for (int i = 0; i < hits.Length; i++)
                {
                    kv.Value[i].LocatedSnippet = located[i];
                    kv.Value[i].IsLocated = true;
                }
            }
        }

        /// <summary>The result's snippet window (located in its batch, or now).
        /// <c>IsMatch</c> false when the line does not pass the filters.</summary>
        public SnippetDescriptor LocateSnippetWindow(SearchResult result, bool requireOrdered = false,
                                                     int contextWords = DefaultContextWords)
        {
            if (result == null) return SnippetDescriptor.NoMatch;
            // A line the batch already located and that did not pass has LocatedSnippet
            // null: it must not be located again (that re-located every filtered line of
            // a distance query one native call at a time).
            var snippet = result.IsLocated ? result.LocatedSnippet : result.Session.LocateBatch(new[] { result.Content })[0];
            result.LocatedSnippet = snippet;
            result.IsLocated = true;
            return snippet == null ? SnippetDescriptor.NoMatch : new SnippetDescriptor(snippet, result.Session.TermAt);
        }

        // ── Build ─────────────────────────────────────────────────────

        /// <summary>The build watermark, committed atomically with the documents. A complete
        /// index also records each book's <c>contentHash</c> and line counts (<see cref="Books"/>)
        /// and the books a per-book update has not finished (<see cref="Pending"/>), issue #29.</summary>
        public sealed class BuildState
        {
            public long LastLineId;
            public long LinesDone;
            public long TotalLines;
            public bool Complete;
            public string Fingerprint = "";
            /// <summary>"bookId:contentHash:lines:notes;..." (null = not recorded: an index built
            /// before issue #29, adopted at the next update when its fingerprint still matches).</summary>
            public string? Books;
            /// <summary>"bookId,bookId,..." of a per-book update in progress (null or "" = none).</summary>
            public string? Pending;
            /// <summary>Books the build skipped because their lines could not be read (book id
            /// as fed, a notes book's virtual id included -> error text). Their catalog positions
            /// stay free; a complete build lists their source books in <see cref="Pending"/>, so the
            /// per-book update writes them, and drops each one it wrote from here.</summary>
            public SortedDictionary<long, string> Skipped = new SortedDictionary<long, string>();

            // v2 puts the new fields before the fingerprint, which may itself hold '|'; v3 adds
            // the skipped books (written only when there are some)
            public string Serialize() => Skipped.Count > 0
                ? string.Join("|", "v3", LastLineId.ToString(CultureInfo.InvariantCulture), LinesDone.ToString(CultureInfo.InvariantCulture),
                    TotalLines.ToString(CultureInfo.InvariantCulture), Complete ? "1" : "0", Books ?? "-", Pending ?? "",
                    FormatSkipped(Skipped), Fingerprint)
                : Books == null && string.IsNullOrEmpty(Pending)
                ? string.Join("|", "v1", LastLineId.ToString(CultureInfo.InvariantCulture), LinesDone.ToString(CultureInfo.InvariantCulture),
                    TotalLines.ToString(CultureInfo.InvariantCulture), Complete ? "1" : "0", Fingerprint)
                : string.Join("|", "v2", LastLineId.ToString(CultureInfo.InvariantCulture), LinesDone.ToString(CultureInfo.InvariantCulture),
                    TotalLines.ToString(CultureInfo.InvariantCulture), Complete ? "1" : "0", Books ?? "-", Pending ?? "", Fingerprint);

            // "bookId:escapedError;..." (the error text percent-escaped: it may hold ';', ':' or '|')
            private static string FormatSkipped(SortedDictionary<long, string> skipped) =>
                string.Join(";", skipped.Select(kv => kv.Key.ToString(CultureInfo.InvariantCulture) + ":" + Uri.EscapeDataString(kv.Value)));

            private static SortedDictionary<long, string> ParseSkipped(string text)
            {
                var d = new SortedDictionary<long, string>();
                foreach (string item in text.Split(new[] { ';' }, StringSplitOptions.RemoveEmptyEntries))
                {
                    int c = item.IndexOf(':');
                    if (c <= 0) continue;
                    d[long.Parse(item.Substring(0, c), CultureInfo.InvariantCulture)] = Uri.UnescapeDataString(item.Substring(c + 1));
                }
                return d;
            }

            public static BuildState? Parse(string? payload)
            {
                if (string.IsNullOrEmpty(payload)) return null;
                if (payload!.StartsWith("v3|", StringComparison.Ordinal))
                {
                    var p3 = payload.Split(new[] { '|' }, 9);
                    if (p3.Length != 9) return null;
                    return new BuildState
                    {
                        LastLineId = long.Parse(p3[1], CultureInfo.InvariantCulture),
                        LinesDone = long.Parse(p3[2], CultureInfo.InvariantCulture),
                        TotalLines = long.Parse(p3[3], CultureInfo.InvariantCulture),
                        Complete = p3[4] == "1",
                        Books = p3[5] == "-" ? null : p3[5],
                        Pending = p3[6],
                        Skipped = ParseSkipped(p3[7]),
                        Fingerprint = p3[8],
                    };
                }
                if (payload.StartsWith("v2|", StringComparison.Ordinal))
                {
                    var p2 = payload.Split(new[] { '|' }, 8);
                    if (p2.Length != 8) return null;
                    return new BuildState
                    {
                        LastLineId = long.Parse(p2[1], CultureInfo.InvariantCulture),
                        LinesDone = long.Parse(p2[2], CultureInfo.InvariantCulture),
                        TotalLines = long.Parse(p2[3], CultureInfo.InvariantCulture),
                        Complete = p2[4] == "1",
                        Books = p2[5] == "-" ? null : p2[5],
                        Pending = p2[6],
                        Fingerprint = p2[7],
                    };
                }
                var parts = payload.Split(new[] { '|' }, 6);
                if (parts.Length != 6 || parts[0] != "v1") return null;
                return new BuildState
                {
                    LastLineId = long.Parse(parts[1], CultureInfo.InvariantCulture),
                    LinesDone = long.Parse(parts[2], CultureInfo.InvariantCulture),
                    TotalLines = long.Parse(parts[3], CultureInfo.InvariantCulture),
                    Complete = parts[4] == "1",
                    Fingerprint = parts[5],
                };
            }
        }

        public BuildState? ReadBuildState()
        {
            if (!SeforimIndex.Exists(_indexPath)) return null;
            return BuildState.Parse(Engine().GetInfo().Payload);
        }

        /// <summary>Where an interrupted build stopped (FtsLib's GetResumeState).</summary>
        public void GetResumeState(out long lineId, out long totalLines, out long resumeOffset)
        {
            lineId = 0; totalLines = 0; resumeOffset = 0;
            var state = ReadBuildState();
            if (state == null || state.Complete) return;
            lineId = state.LastLineId;
            totalLines = state.TotalLines;
            resumeOffset = state.LinesDone;
        }

        /// <summary>
        /// Builds the index, or resumes an interrupted build of the SAME database, or
        /// returns at once when a complete index of this database exists. Lines go in
        /// catalog order; every <paramref name="linesPerCommit"/> lines are committed
        /// together with the watermark, so a kill loses at most one batch and never
        /// corrupts. A resume whose corpus no longer matches rebuilds from scratch.
        /// The default, 1,000,000 lines, is the disjoint full build's (the engine's auto
        /// writer merges 4 adjacent segments as it goes after each commit; 20,000 made
        /// 398 commits that cost 4.8 min on the feeding thread, buildprof run 46244427221).
        /// Progress is reported every <see cref="ProgressEveryLines"/> lines either way.
        /// </summary>
        /// <param name="indexOptions">Applies to a from-scratch build only.</param>
        public void BuildLines(Action<long, long>? onProgress = null, CancellationToken ct = default,
                               IndexOptions? indexOptions = null, int linesPerCommit = DefaultLinesPerCommit,
                               long heapBytes = 0, long maxLines = 0, Action<string, TimeSpan>? onStage = null,
                               Action<string, StageMemory>? onStageMemory = null,
                               Action<long, string>? onBookSkipped = null)
        {
            _onStage = onStage;
            _onBookSkipped = onBookSkipped;
            _onStageMemory = onStageMemory;
            using var sampler = onStageMemory != null ? new StageMemorySampler() : null;
            _sampler = sampler;
            try { BuildLinesCore(onProgress, ct, indexOptions, linesPerCommit, heapBytes, maxLines); }
            finally { _sampler = null; }
        }

        private void BuildLinesCore(Action<long, long>? onProgress, CancellationToken ct, IndexOptions? indexOptions,
                                    int linesPerCommit, long heapBytes, long maxLines)
        {
            string fingerprint = _source.ContentFingerprint(IndexFormatVersion);
            var state = ReadBuildState();
            if (state != null && state.Fingerprint == fingerprint && state.Complete)
            {
                MergeSegments(heapBytes); // indexes built before merging existed
                return;
            }

            bool resume = state != null && state.Fingerprint == fingerprint && state.LinesDone > 0;
            if (!resume)
            {
                lock (_openLock) { _index?.Dispose(); _index = null; }
                Directory.CreateDirectory(_indexPath);
                using (SeforimIndex.Create(_indexPath, indexOptions)) { }
                using var c = _openCorpus();
                state = new BuildState { TotalLines = c.CountDocuments(), Fingerprint = fingerprint };
            }

            try
            {
                var indexing = System.Diagnostics.Stopwatch.StartNew();
                _sampler?.Restart();
                RunBuild(state!, resume, onProgress, ct, linesPerCommit, heapBytes, maxLines, indexing);
            }
            catch (IndexNoLongerMatchesCorpusException)
            {
                // FtsLib: wipe and build from scratch.
                lock (_openLock) { _index?.Dispose(); _index = null; }
                using (SeforimIndex.Create(_indexPath, indexOptions)) { }
                using var c = _openCorpus();
                var fresh = new BuildState { TotalLines = c.CountDocuments(), Fingerprint = fingerprint };
                _sampler?.Restart();
                RunBuild(fresh, false, onProgress, ct, linesPerCommit, heapBytes, maxLines,
                         System.Diagnostics.Stopwatch.StartNew());
            }
        }

        /// <summary>Lines per commit of a full build (see <see cref="BuildLines"/>).</summary>
        public const int DefaultLinesPerCommit = 1_000_000;
        /// <summary>A build's progress callback fires every this many lines (and at each commit).</summary>
        public const int ProgressEveryLines = 20_000;

        /// <summary>Build stage reporter (stage name, duration); null = silent.</summary>
        private Action<string, TimeSpan>? _onStage;
        /// <summary>Build stage memory reporter (issue #20); null = not sampled.</summary>
        private Action<string, StageMemory>? _onStageMemory;
        private StageMemorySampler? _sampler;
        /// <summary>A book the build skipped (book id as fed, error text); null = silent.</summary>
        private Action<long, string>? _onBookSkipped;

        /// <summary>Read-queue line cap of a build (issue #20): lines read from seforim.db
        /// waiting for the indexing thread.</summary>
        public int ReadQueueMaxLines { get; set; } = 4096;
        /// <summary>Read-queue byte cap (UTF-16 text bytes); one larger line still passes alone.</summary>
        public long ReadQueueMaxBytes { get; set; } = 64_000_000;
        /// <summary>The last build's read queue: peaks and waits (null before a build).</summary>
        public string? LastReadQueueReport { get; private set; }

        private void Stage(string name, System.Diagnostics.Stopwatch sw)
        {
            _onStage?.Invoke(name, sw.Elapsed);
            if (_sampler != null) _onStageMemory?.Invoke(name, _sampler.Take());
            sw.Restart();
        }

        private void RunBuild(BuildState state, bool resume, Action<long, long>? onProgress, CancellationToken ct,
                              int linesPerCommit, long heapBytes, long maxLines, System.Diagnostics.Stopwatch stage)
        {
            // heapBytes 0 = the engine's full-build writer (auto mode): one indexing thread
            // over the catalog-ordered feed (disjoint segments, merged as it goes) at normal
            // priority, memory budget following the machine's load
            using var writer = heapBytes > 0 ? Engine().OpenWriter(heapBytes) : Engine().OpenWriter();
            // The feeding and reading threads stay at normal priority: the OS background mode
            // starved the build on Windows (buildprof run 46244427221). Build A/B only:
            // SEFORIM_EXP_LEGACY_BUILD=1 brings back the background mode.
            string? lv = Environment.GetEnvironmentVariable("SEFORIM_EXP_LEGACY_BUILD");
            bool legacy = !string.IsNullOrEmpty(lv) && lv != "0";
            using var background = legacy ? BackgroundPriority.Enter() : null;

            // Resume re-reads the feed from LinesDone-1: its first line must be the last
            // committed one, or the corpus changed under the index.
            long skip = resume ? state.LinesDone - 1 : 0;

            // Issue #20: a reader thread reads seforim.db into a queue bounded by lines AND bytes,
            // this thread feeds the writer from it (DB read + decode overlap tokenizing). The
            // queue's peaks and both sides' waits go into the build report.
            // A book whose lines cannot be read goes through the queue as one SkippedBookMarker
            // item (Text = the error, Skip = its lines not read): the build skips that book only.
            var queue = new BoundedLineQueue<(long Id, string Text, long BookId, long Skip)>(ReadQueueMaxLines, ReadQueueMaxBytes);
            using var stop = CancellationTokenSource.CreateLinkedTokenSource(ct);
            var reader = new Thread(() =>
            {
                try
                {
                    using var readerBackground = legacy ? BackgroundPriority.Enter() : null;
                    using var corpus = _openCorpus();
                    bool open = true;
                    void OnBookError(long book, long left, Exception e) =>
                        open = open && queue.Add((SkippedBookMarker, Truncate(e.GetType().Name + ": " + e.Message, 2000), book, left), 4096);
                    static string Truncate(string t, int n) => t.Length <= n ? t : t.Substring(0, n);
                    foreach (var d in corpus.ReadDocumentsWithBookInResultOrder(skip, stop.Token, OnBookError))
                    {
                        if (!open || !queue.Add((d.Id, d.Text, d.BookId, 0L), 2L * (d.Text?.Length ?? 0) + 64)) break;
                    }
                    queue.Complete();
                }
                catch (OperationCanceledException) when (stop.IsCancellationRequested) { queue.Complete(); }
                catch (Exception e) { queue.Complete(e); }
            }) { IsBackground = true, Name = "seforim.db build reader" };
            reader.Start();
            try
            {
                FeedFromQueue(queue, writer, state, resume, onProgress, ct, linesPerCommit, maxLines, stage);
            }
            finally
            {
                stop.Cancel();
                queue.Complete();
                reader.Join();
                LastReadQueueReport = queue.ToString();
            }
        }

        /// <summary>The read queue's id of a skipped-book item (no line id is negative).</summary>
        private const long SkippedBookMarker = long.MinValue;

        private void FeedFromQueue(BoundedLineQueue<(long Id, string Text, long BookId, long Skip)> queue,
                                   SeforimIndexWriter writer, BuildState state, bool resume,
                                   Action<long, long>? onProgress, CancellationToken ct, int linesPerCommit,
                                   long maxLines, System.Diagnostics.Stopwatch stage)
        {
            bool verifyFirst = resume, sawFirst = false, capped = false;
            int sinceCommit = 0;
            while (queue.TryTake(out var doc))
            {
                ct.ThrowIfCancellationRequested();
                var (id, text, bookId, skipLines) = doc;
                if (id == SkippedBookMarker)
                {
                    // One book could not be read: skip it, not the build. Its lines written so far
                    // go (committed or not), its catalog positions stay free so the order holds,
                    // and it is recorded; the per-book update writes it later (Pending at the end).
                    // On a resume the first line read is the last committed one, already counted.
                    if (verifyFirst) { verifyFirst = false; sawFirst = true; skipLines = Math.Max(0, skipLines - 1); }
                    writer.DeleteBook(bookId);
                    state.LinesDone += skipLines;
                    state.Skipped[bookId] = text;
                    _onBookSkipped?.Invoke(bookId, text);
                    onProgress?.Invoke(state.LinesDone, state.TotalLines);
                    continue;
                }
                if (verifyFirst)
                {
                    verifyFirst = false;
                    sawFirst = true;
                    if (id != state.LastLineId)
                        throw new IndexNoLongerMatchesCorpusException($"position {state.LinesDone} was line {state.LastLineId}, now line {id}");
                    continue;
                }
                if (maxLines > 0 && state.LinesDone >= maxLines) { capped = true; break; }

                writer.Add(ToLineDocument(id, state.LinesDone, bookId, text));
                state.LinesDone++;
                state.LastLineId = id;
                if (++sinceCommit >= linesPerCommit)
                {
                    writer.Commit(state.Serialize());
                    sinceCommit = 0;
                    onProgress?.Invoke(state.LinesDone, state.TotalLines);
                }
                else if (state.LinesDone % ProgressEveryLines == 0)
                    onProgress?.Invoke(state.LinesDone, state.TotalLines);
            }
            ct.ThrowIfCancellationRequested();
            if (resume && !sawFirst)
                throw new IndexNoLongerMatchesCorpusException($"the corpus has fewer than {state.LinesDone} lines");

            state.Complete = !capped;
            if (state.Complete && state.Skipped.Count > 0)
            {
                // the per-book update writes the skipped books (a notes book through its source book)
                state.Pending = string.Join(",", state.Skipped.Keys
                    .Select(b => global::SeforimSearch.Demo.SeforimDb.SeforimDbNoteIds.TryDecodeBook(b, out long src) ? src : b)
                    .Distinct().Select(b => b.ToString(CultureInfo.InvariantCulture)));
                // and needs the per-book record to run: every book's current stamp (a skipped one
                // with its real line counts, so writing it later keeps the positions)
                state.Books ??= CurrentBooksRecord();
            }
            writer.Commit(state.Serialize());
            onProgress?.Invoke(state.LinesDone, state.TotalLines);
            Stage("indexing (read DB + tokenize + write segments + commits)", stage);

            // One segment = one term dictionary per walk (FtsLib had one too). A
            // build commits every linesPerCommit lines, leaving dozens of segments,
            // and every expansion walk repeats per segment (measured: *יצח* 4.8 s
            // over 37 segments).
            if (state.Complete)
            {
                writer.MergeAndClose();
                Stage("merge into one segment", stage);
                BuildFmSidecarReported(stage);
            }
        }

        /// <summary>The document the build writes for one corpus line at catalog
        /// <paramref name="position"/>.</summary>
        private static LineDocument ToLineDocument(long id, long position, long bookId, string text) =>
            new LineDocument
            {
                // Otzaria's rule: a heading interrupts the text, no phrase continues into or out of it.
                // A footnote (virtual notes-book line, issue #13) is a text of its own: never joined.
                // Sections: the engine applies Otzaria's rule (a new section at each heading line);
                // a footnote takes its anchor line's section, as Otzaria indexes a note in its line.
                LineId = id, Position = position, BookId = bookId, Text = text,
                SectionOf = global::SeforimSearch.Demo.SeforimDb.SeforimDbNoteIds.IsVirtual(id)
                    ? global::SeforimSearch.Demo.SeforimDb.SeforimDbNoteIds.SourceLineOf(id) : (long?)null,
                NoCross = text.StartsWith("<h", StringComparison.Ordinal) || global::SeforimSearch.Demo.SeforimDb.SeforimDbNoteIds.IsVirtual(id),
            };

        /// <summary>Reads the documents of the lines at catalog positions
        /// [<paramref name="first"/>, first + <paramref name="count"/>) from seforim.db: the same
        /// documents the build writes. A host updating changed lines deletes each line id and adds
        /// its document again (<see cref="SeforimIndexWriter.Delete"/> + Add); the demo's
        /// <c>load</c> benchmark (issue #31) does so while searches run.</summary>
        public List<LineDocument> ReadLineDocuments(long first, int count, CancellationToken ct = default)
        {
            var docs = new List<LineDocument>(count);
            if (count <= 0) return docs;
            using var corpus = _openCorpus();
            long position = first;
            foreach (var (id, text, bookId) in corpus.ReadDocumentsWithBookInResultOrder(first, ct))
            {
                docs.Add(ToLineDocument(id, position++, bookId, text));
                if (docs.Count >= count) break;
            }
            return docs;
        }

        /// <summary>Opens a writer on this index (fixed resources, see
        /// <see cref="SeforimIndex.OpenWriter(long, int, bool)"/>). One writer per index directory:
        /// a second one throws the engine's lock error. Commit it with
        /// <see cref="CommitKeepingBuildState"/> so the index stays built.</summary>
        public SeforimIndexWriter OpenWriter(long heapBytes, int threads) => Engine().OpenWriter(heapBytes, threads);

        /// <summary>Commits <paramref name="writer"/> with the index's current build state as
        /// the payload (a commit without it would leave the index "not built").</summary>
        public void CommitKeepingBuildState(SeforimIndexWriter writer) => writer.Commit(ReadBuildState()?.Serialize());

        /// <summary>Builds the FM sidecar and reports the outcome as a build stage line:
        /// built (with its time), not built (several segments or no terms), or FAILED
        /// with the engine's reason (then rethrown: never a silent skip; the index itself
        /// is complete and searches use the walk until the sidecar is rebuilt).</summary>
        private void BuildFmSidecarReported(System.Diagnostics.Stopwatch stage)
        {
            bool built;
            try { built = Engine().BuildFmSidecar(); }
            catch (Exception e)
            {
                Stage("FM-index sidecar FAILED: " + e.Message, stage);
                throw;
            }
            Stage(built ? "FM-index sidecar" : "FM-index sidecar not built (several segments or no terms)", stage);
        }

        /// <summary>Merges the index into one segment if it has several (a no-op
        /// otherwise) and builds the FM-index sidecar over it (FtsLib's
        /// <c>BuildFmSidecar</c>; skipped when it already matches). Call after
        /// updates when the index is mostly read.</summary>
        public void MergeSegments(long heapBytes = 0)
        {
            using (var writer = heapBytes > 0 ? Engine().OpenWriter(heapBytes) : Engine().OpenWriter())
                writer.MergeAndClose();
            if (!Engine().HasFmSidecar) BuildFmSidecarReported(System.Diagnostics.Stopwatch.StartNew());
        }

        public void Dispose()
        {
            lock (_openLock) { _index?.Dispose(); _index = null; }
        }
    }

    /// <summary>A resumed build found the corpus no longer matches the index.</summary>
    public sealed class IndexNoLongerMatchesCorpusException : Exception
    {
        public IndexNoLongerMatchesCorpusException(string message) : base(message) { }
    }
}
