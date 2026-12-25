using System;
using System.Collections.Generic;
using System.Threading;
using System.Threading.Tasks;
using KitveiHakodesh.Search.Native;
using KitveiHakodesh.Search.Semantic;

namespace KitveiHakodesh.Search
{
    /// <summary>Which sides a hybrid search takes its lines from.</summary>
    public enum HybridMode { Hybrid, Lexical, Semantic }

    /// <summary>Grouping of a hybrid list: lines of one section, or lines of the same text, as one hit.</summary>
    public enum HybridGrouping { None, SameSection, IdenticalText }

    /// <summary>The order of a hybrid list: by the fused score, or by book (<see cref="HybridSearchRequest.BookOrder"/>)
    /// then line. Books with <see cref="HybridMode"/> lexical and no grouping fuses nothing: every full-text line in
    /// that order, streamed (no 10,000-line cap; no scores; no texts asked for).</summary>
    public enum HybridOrder { Relevance, Books }

    /// <summary>Which side found a line.</summary>
    public enum HybridSource { Both, Lexical, Semantic }

    /// <summary>A user's mark on a result line: the semantic side's query moves toward the lines
    /// marked relevant and away from the others (Otzaria's votes).</summary>
    public readonly struct HybridVote
    {
        public HybridVote(string text, bool relevant) { Text = text ?? throw new ArgumentNullException(nameof(text)); Relevant = relevant; }
        /// <summary>The marked line's text.</summary>
        public string Text { get; }
        public bool Relevant { get; }
    }

    /// <summary>One hybrid search (<see cref="SeforimIndex.HybridSearch"/>): the full-text search, the
    /// semantic query and how the one list is ranked and paged.</summary>
    public sealed class HybridSearchRequest
    {
        /// <summary>The full-text side, as for <see cref="SeforimIndex.Search(SearchOptions)"/> (exact or
        /// fuzzy words, books). Null: semantic mode only.</summary>
        public SearchOptions? FullText { get; set; }
        /// <summary>The text the semantic side embeds.</summary>
        public string Query { get; set; } = "";
        /// <summary>Hits in the page (1..10,000; offset + k past 10,000 is cut at it).</summary>
        public int K { get; set; } = 20;
        /// <summary>Hits skipped (the next page).</summary>
        public int Offset { get; set; }
        /// <summary>Books the semantic side may answer from; null = the full-text side's
        /// <see cref="SearchOptions.Books"/>.</summary>
        public IReadOnlyList<long>? Books { get; set; }
        public HybridMode Mode { get; set; }
        public HybridGrouping Grouping { get; set; }
        /// <summary>The ranking preset: "Fast", "Balanced" (null) or "Best".</summary>
        public string? Profile { get; set; }
        /// <summary>Every ranking parameter (a RankingProfile object), in place of <see cref="Profile"/>.</summary>
        public IDictionary<string, object?>? Ranking { get; set; }
        public List<HybridVote> Votes { get; } = new List<HybridVote>();
        /// <summary>Optional number column holding each line's index in its book. Null (the default): the
        /// line's catalog position less its book's first position (the index's positions are dense per book
        /// in line order, as the library build and per-book updates write them).</summary>
        public string? LineIndexColumn { get; set; }
        /// <summary>Optional number column, read for both sides' lines: the line's section (section bonus,
        /// same-section grouping; 0 is never grouped). Null: the index's own section
        /// (<see cref="LineDocument.ScopeKey"/>).</summary>
        public string? SectionColumn { get; set; }
        /// <summary>Optional number column, read for both sides' lines: a hash of the line's text (duplicates,
        /// identical-text grouping; 0 is never grouped). Null: the vector set's key of the line, under which
        /// lines of 5 to 19 letters do not group.</summary>
        public string? LineHashColumn { get; set; }
        /// <summary>Optional stored text column: the line's text (phrase and rare-word bonuses).</summary>
        public string? TextColumn { get; set; }
        /// <summary>Full-text lines handed to the ranking; null = Offset + 2K (10,000 at most).</summary>
        public int? LexicalPool { get; set; }
        public HybridOrder Order { get; set; }
        /// <summary>Book ids in the order <see cref="HybridOrder.Books"/> shows them (the catalogue or
        /// generation order); books not listed come after.</summary>
        public IReadOnlyList<long>? BookOrder { get; set; }
        /// <summary>The host gives the full-text lines' texts (the library index stores none): the phrase and
        /// rare-word bonuses read them, and without a vector set the identical-text key. Only the texts of the
        /// lines a window ranks are asked for (its full-text pool), through the text source of a
        /// <see cref="HybridSession"/> (or of <see cref="SeforimIndex.HybridSearch"/>). Ignored with
        /// <see cref="TextColumn"/>.</summary>
        public bool HostTexts { get; set; }
        /// <summary>The host's foundational books (Otzaria's <c>/base</c> facet): their full-text lines get
        /// the ranking's foundational bonus.</summary>
        public IReadOnlyList<long>? FoundationalBooks { get; set; }
        /// <summary>An option (off by default; Otzaria asked for it): the vector set's lines are moved to where they
        /// are in the host's library now, before fusion, for a library at another version than its set. Rarely
        /// needed: a library update always comes together with its set's update (one atomic update), and a library
        /// updated without its set is a wrong update. The engine never turns semantic search off when the versions
        /// differ; the host decides and sets this while they differ. Sessions only: the session's book rows source
        /// gives each book's rows a page asks for.</summary>
        public bool RelocateLines { get; set; }

        internal byte[] ToWire()
        {
            var w = new WireWriter().BeginObject();
            if (FullText != null) { w.Name("full_text"); FullText.Write(w); }
            w.Name("semantic").BeginObject().Field("query", Query).Field("k", K).Field("offset", Offset)
                .Field("mode", Mode switch { HybridMode.Lexical => "lexical", HybridMode.Semantic => "semantic", _ => "hybrid" });
            if (Books != null) { w.Name("books").BeginArray(); foreach (long b in Books) w.Long(b); w.End(); }
            if (Grouping != HybridGrouping.None) w.Field("grouping", Grouping == HybridGrouping.SameSection ? "same_section" : "identical_text");
            if (Profile != null) w.Field("profile", Profile);
            if (Ranking != null) { w.Name("ranking"); Sss.Write(w, Ranking); }
            w.Name("votes").BeginArray();
            foreach (var v in Votes) w.BeginObject().Field("text", v.Text).Field("relevant", v.Relevant).End();
            w.End().End();
            w.Name("columns").BeginObject();
            if (LineIndexColumn != null) w.Field("line_index", LineIndexColumn);
            if (SectionColumn != null) w.Field("section", SectionColumn);
            if (LineHashColumn != null) w.Field("line_hash", LineHashColumn);
            if (TextColumn != null) w.Field("text", TextColumn);
            w.End();
            if (LexicalPool.HasValue) w.Field("lexical_pool", Math.Max(0, LexicalPool.Value));
            if (Order == HybridOrder.Books) w.Field("order", "books");
            if (BookOrder != null) { w.Name("book_order").BeginArray(); foreach (long b in BookOrder) w.Long(b); w.End(); }
            if (HostTexts) w.Field("host_texts", true);
            if (FoundationalBooks is { Count: > 0 }) { w.Name("foundational_books").BeginArray(); foreach (long b in FoundationalBooks) w.Long(b); w.End(); }
            if (RelocateLines) w.Field("relocate_lines", true);
            return w.End().ToBytes();
        }
    }

    /// <summary>A line of a hybrid list: the host reads its text by (BookId, LineIndex).</summary>
    public sealed class HybridHit
    {
        internal HybridHit(Dictionary<string, object?> j)
        {
            BookId = Sss.L(j["book_id"]); LineIndex = Sss.L(j["line_index"]);
            LineId = j["line_id"] == null ? (long?)null : Sss.L(j["line_id"]);
            Source = (j["source"] as string) switch { "both" => HybridSource.Both, "lexical" => HybridSource.Lexical, _ => HybridSource.Semantic };
            Score = Sss.D(j["score"]);
            LexicalScore = j["lexical_score"] == null ? (double?)null : Sss.D(j["lexical_score"]);
            SemanticScore = j["semantic_score"] == null ? (double?)null : Sss.D(j["semantic_score"]);
            Window = j["window"] == null ? (int?)null : (int)Sss.L(j["window"]);
            MergedCount = (int)Sss.L(j["merged_count"]);
            var merged = new List<(long, long, double?, int?)>();
            foreach (var m in (List<object?>)j["merged"]!)
            {
                var g = Sss.Map(m);
                g.TryGetValue("semantic_score", out var s);
                g.TryGetValue("window", out var w);
                merged.Add((Sss.L(g["book_id"]), Sss.L(g["line_index"]), s == null ? (double?)null : Sss.D(s), w == null ? (int?)null : (int)Sss.L(w)));
            }
            Merged = merged;
        }
        public long BookId { get; }
        public long LineIndex { get; }
        /// <summary>The full-text side's line id, when it found the line.</summary>
        public long? LineId { get; }
        public HybridSource Source { get; }
        /// <summary>The fused score the list is ranked by.</summary>
        public double Score { get; }
        public double? LexicalScore { get; }
        public double? SemanticScore { get; }
        /// <summary>The window whose vector matched, when the semantic side found the line.</summary>
        public int? Window { get; }
        /// <summary>Lines this hit stands for under grouping, itself included.</summary>
        public int MergedCount { get; }
        /// <summary>The other lines grouped under it; each with its own vector score and window when fusion
        /// took it from the semantic side.</summary>
        public IReadOnlyList<(long BookId, long LineIndex, double? SemanticScore, int? Window)> Merged { get; }
    }

    /// <summary>What a hybrid search found: one page of the ranked list and its counts.</summary>
    public sealed class HybridSearchResult
    {
        internal HybridSearchResult(Dictionary<string, object?> j)
        {
            var hits = new List<HybridHit>();
            foreach (var h in (List<object?>)j["hits"]!) hits.Add(new HybridHit(Sss.Map(h)));
            Hits = hits;
            Total = Sss.L(j["total"]);
            GroupCount = j["group_count"] == null ? (long?)null : Sss.L(j["group_count"]);
            Mode = (j["mode"] as string) switch { "lexical" => HybridMode.Lexical, "semantic" => HybridMode.Semantic, _ => HybridMode.Hybrid };
            SemanticAvailable = (bool)j["semantic_available"]!;
            SemanticSkipped = (bool)j["semantic_skipped"]!;
            FallbackReason = j["fallback_reason"] as string;
            Generation = Sss.L(j["generation"]);
            FullTextTotal = Sss.L(j["fulltext_total"]);
            FullTextTotalExact = j.TryGetValue("fulltext_total_exact", out var exact) && exact is bool e && e;
            FullTextCandidates = Sss.L(j["fulltext_candidates"]);
            Truncated = (bool)j["truncated"]!;
            // how the full-text side was served, as a plain search's GetInfo
            var fullText = j.TryGetValue("fulltext", out var ft) ? ft as Dictionary<string, object?> : null;
            var notices = new List<string>();
            if (fullText != null && fullText.TryGetValue("notices", out var ns) && ns is List<object?> nl)
                foreach (var x in nl) notices.Add((string)x!);
            FullTextInfo = new SearchInfo(notices,
                fullText != null && fullText.TryGetValue("truncated", out var t) && t is bool tb && tb,
                fullText != null && fullText.TryGetValue("order_stamp", out var st) ? (st as string) ?? "" : "",
                fullText != null && fullText.TryGetValue("declined", out var d) && d is bool db && db);
            HasMore = (bool)j["has_more"]!;
            LatencyMs = Sss.L(j["latency_ms"]);
            var need = new List<long>();
            if (j.TryGetValue("need_texts", out var n) && n is List<object?> ids)
                foreach (var id in ids) need.Add(Sss.L(id));
            NeedTexts = need;
            var books = new List<long>();
            if (j.TryGetValue("need_books", out var nb) && nb is List<object?> bids)
                foreach (var id in bids) books.Add(Sss.L(id));
            NeedBooks = books;
        }
        /// <summary>Books whose rows the session needs first (<see cref="HybridSearchRequest.RelocateLines"/>);
        /// <see cref="HybridSession.Page"/> answers it itself through its book rows source.</summary>
        internal IReadOnlyList<long> NeedBooks { get; }
        /// <summary>Line ids whose texts the session needs first (<see cref="HybridSearchRequest.HostTexts"/>);
        /// <see cref="HybridSession.Page"/> answers it itself through its text source.</summary>
        internal IReadOnlyList<long> NeedTexts { get; }
        public IReadOnlyList<HybridHit> Hits { get; }
        /// <summary>Lines in the whole ranked list (under grouping, the grouped lines).</summary>
        public long Total { get; }
        /// <summary>Groups in the whole list, under grouping.</summary>
        public long? GroupCount { get; }
        /// <summary>The mode that ran: Lexical when the semantic side could not serve a hybrid search.</summary>
        public HybridMode Mode { get; }
        /// <summary>False when the semantic side did not serve the search: it could not
        /// (<see cref="FallbackReason"/> says why), or was not asked (<see cref="SemanticSkipped"/>).</summary>
        public bool SemanticAvailable { get; }
        /// <summary>The semantic side was not asked, so nothing is wrong with it: a full-text-only search, or
        /// one whose query (a quoted phrase, by default) gives that side no weight.</summary>
        public bool SemanticSkipped { get; }
        public string? FallbackReason { get; }
        public long Generation { get; }
        /// <summary>The lines the full-text search matched: all of them when <see cref="FullTextTotalExact"/>
        /// (always for plain words), else the lines read so far (a phrase or distance whose list was cut at
        /// the 10,001 lines a session holds).</summary>
        public long FullTextTotal { get; }
        /// <summary><see cref="FullTextTotal"/> is the whole count.</summary>
        public bool FullTextTotalExact { get; }
        /// <summary>The full-text lines handed to the ranking.</summary>
        public long FullTextCandidates { get; }
        /// <summary>The fused list passed the 10,000-line cap: the lines past it cannot be paged to
        /// (<see cref="HasMore"/> is false at the cap). With <see cref="HybridOrder.Books"/> and a vector set it is
        /// almost always true (the semantic side fills its window); it says nothing is wrong with the page.</summary>
        public bool Truncated { get; }
        /// <summary>How the full-text side was served (its notices, a walk cut at its cap, a declined
        /// search), as <see cref="SearchSession.GetInfo"/> says for a plain search.</summary>
        public SearchInfo FullTextInfo { get; }
        public long LatencyMs { get; }
        /// <summary>More hits after this page (in a <see cref="HybridSession"/>: held, or a wider window may add some).</summary>
        public bool HasMore { get; }
    }

    public sealed unsafe partial class SeforimIndex
    {
        /// <summary>Hybrid search: the full-text search on this index and the semantic search on
        /// <paramref name="vectors"/> (null = none: the full-text lines alone, ranked the same way), one ranked
        /// page of both. Cancelling <paramref name="ct"/> stops both sides (<see cref="OperationCanceledException"/>).</summary>
        public HybridSearchResult HybridSearch(HybridSearchRequest request, SemanticEngine? vectors = null, CancellationToken ct = default)
            => HybridSearch(request, null, vectors, ct);

        /// <summary>The hybrid search with a text source (<see cref="HybridSearchRequest.HostTexts"/>), on the
        /// thread pool (<paramref name="texts"/> is called there).</summary>
        public Task<HybridSearchResult> HybridSearchAsync(HybridSearchRequest request, Func<IReadOnlyList<long>, IReadOnlyList<string?>>? texts = null,
            SemanticEngine? vectors = null, CancellationToken ct = default)
            => Task.Run(() => HybridSearch(request, texts, vectors, ct), ct);

        /// <summary><see cref="HybridSearch(HybridSearchRequest, SemanticEngine?, CancellationToken)"/> with the
        /// texts of <see cref="HybridSearchRequest.HostTexts"/> read from <paramref name="texts"/> (line ids to
        /// their texts, aligned; null for a line it has none of).</summary>
        public HybridSearchResult HybridSearch(HybridSearchRequest request, Func<IReadOnlyList<long>, IReadOnlyList<string?>>? texts,
            SemanticEngine? vectors = null, CancellationToken ct = default)
        {
            if (request == null) throw new ArgumentNullException(nameof(request));
            if (request.HostTexts && request.TextColumn == null)
            {
                using var session = new HybridSession(request, texts);
                return session.Page(this, request.Offset, request.K, vectors, ct);
            }
            ct.ThrowIfCancellationRequested();
            byte[] wire = request.ToWire();
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.CanBeCanceled
                ? ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token)
                : default;
            IntPtr Call(IntPtr engine)
            {
                fixed (byte* p = wire)
                    return NativeMethods.se_hybrid_search(_handle, engine, p, (UIntPtr)wire.Length, token);
            }
            // the engine is held for the call: a Dispose elsewhere frees it only after
            IntPtr raw = vectors == null ? Call(IntPtr.Zero) : vectors.Use(Call);
            if (raw == IntPtr.Zero) throw Interop.Fail(Interop.LastError());
            return new HybridSearchResult(Sss.Map(Wire.Take(raw, exactIntegers: true)));
        }
    }

    /// <summary>One combined result list paged in order, as Otzaria's pagination session: page 2 and on
    /// continue the lines shown (no line repeats or is skipped although a wider window fuses into another
    /// order; under grouping no line shows twice, as a hit or inside a group), and a page already held costs
    /// nothing. A page past what it holds fuses a wider window (at least double, up to 10,000 lines). Use one
    /// per result list; one thread at a time; <see cref="Dispose"/> when the list closes: the session holds its
    /// full-text search open (that view of the index, up to 10,001 lines) until then (the finalizer frees a
    /// session never disposed, later). A page's cancel stops only that page. A page served from the lines
    /// held always comes; one that needs a wider window after the index or the vector set changed (a reload,
    /// an update, another vector generation) fails with a stale-session error: start a new session.</summary>
    public sealed unsafe class HybridSession : IDisposable
    {
        private readonly HybridSessionHandle _h;
        private readonly Func<IReadOnlyList<long>, IReadOnlyList<string?>>? _texts;
        private readonly Func<long, HybridBookRows>? _bookRows;

        /// <summary>A session of <paramref name="request"/> (its <see cref="HybridSearchRequest.K"/> and
        /// <see cref="HybridSearchRequest.Offset"/> are not used: each page names its own).
        /// <paramref name="texts"/>: with <see cref="HybridSearchRequest.HostTexts"/>, the texts of the given
        /// line ids, aligned (null for a line it has none of); called from <see cref="Page"/> on its thread,
        /// with only the lines a window ranks. <paramref name="bookRows"/>: with
        /// <see cref="HybridSearchRequest.RelocateLines"/>, a book's rows as the host's library holds it now; called
        /// from <see cref="Page"/> on its thread, once per book a session's hits name.</summary>
        public HybridSession(HybridSearchRequest request, Func<IReadOnlyList<long>, IReadOnlyList<string?>>? texts = null,
            Func<long, HybridBookRows>? bookRows = null)
        {
            if (request == null) throw new ArgumentNullException(nameof(request));
            if (request.HostTexts && request.TextColumn == null && texts == null)
                throw new ArgumentException("HostTexts needs a text source", nameof(texts));
            if (request.RelocateLines && bookRows == null)
                throw new ArgumentException("RelocateLines needs a book rows source", nameof(bookRows));
            _texts = texts;
            _bookRows = bookRows;
            NativeAbi.EnsureLoaded();
            byte[] wire = request.ToWire();
            fixed (byte* p = wire) _h = NativeMethods.se_hybrid_session_new(p, (UIntPtr)wire.Length);
            if (_h.IsInvalid) throw Interop.Fail(Interop.LastError());
        }

        /// <summary>The page <paramref name="offset"/> .. offset + <paramref name="k"/> on <paramref name="index"/>
        /// and <paramref name="vectors"/> (null = no vector set). Cancelling <paramref name="ct"/> stops it
        /// (<see cref="OperationCanceledException"/>).</summary>
        public HybridSearchResult Page(SeforimIndex index, int offset, int k, SemanticEngine? vectors = null, CancellationToken ct = default)
        {
            if (index == null) throw new ArgumentNullException(nameof(index));
            if (offset < 0) throw new ArgumentOutOfRangeException(nameof(offset));
            if (k <= 0) throw new ArgumentOutOfRangeException(nameof(k));
            if (_h.IsClosed) throw new ObjectDisposedException(nameof(HybridSession));
            ct.ThrowIfCancellationRequested();
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.CanBeCanceled
                ? ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token)
                : default;
            IntPtr Call(IntPtr engine) =>
                NativeMethods.se_hybrid_session_page(index.Handle, engine, _h, (UIntPtr)offset, (UIntPtr)k, token);
            while (true)
            {
                IntPtr raw = vectors == null ? Call(IntPtr.Zero) : vectors.Use(Call);
                if (raw == IntPtr.Zero) throw Interop.Fail(Interop.LastError());
                var result = new HybridSearchResult(Sss.Map(Wire.Take(raw, exactIntegers: true)));
                if (result.NeedBooks.Count > 0)
                {
                    // the set's lines are moved by the books' rows: given, the page runs again
                    foreach (long book in result.NeedBooks)
                    {
                        ct.ThrowIfCancellationRequested();
                        AddBookRows(book, _bookRows!(book) ?? throw new InvalidOperationException("the book rows source gave none"));
                    }
                    continue;
                }
                if (result.NeedTexts.Count == 0) return result;
                // the window's full-text lines first need their texts: given, the page goes on from the
                // open search (nothing runs again)
                ct.ThrowIfCancellationRequested();
                var texts = _texts!(result.NeedTexts);
                if (texts == null || texts.Count != result.NeedTexts.Count)
                    throw new InvalidOperationException("the text source must give one text per line id");
                AddTexts(result.NeedTexts, texts);
            }
        }

        /// <summary><see cref="Page"/> on the thread pool (the text source is called there).</summary>
        public Task<HybridSearchResult> PageAsync(SeforimIndex index, int offset, int k, SemanticEngine? vectors = null, CancellationToken ct = default)
            => Task.Run(() => Page(index, offset, k, vectors, ct), ct);

        private void AddTexts(IReadOnlyList<long> ids, IReadOnlyList<string?> texts)
        {
            int n = ids.Count;
            var idArray = new ulong[n];
            var strings = new string[n];
            for (int i = 0; i < n; i++) { idArray[i] = (ulong)ids[i]; strings[i] = texts[i] ?? ""; }
            int r = SearchSession.WithTexts(strings, (p, l) =>
            {
                fixed (ulong* idp = idArray)
                    return NativeMethods.se_hybrid_session_add_texts(_h, idp, p, l, (UIntPtr)n);
            });
            if (r != 0) throw Interop.Fail(Interop.LastError());
        }

        private void AddBookRows(long bookId, HybridBookRows book)
        {
            var w = new WireWriter().BeginObject().Field("book_id", bookId);
            w.Name("rows").BeginArray();
            foreach (var row in book.Rows) w.String(row ?? "");
            w.End().Name("notes").BeginArray();
            foreach (var n in book.Notes)
            {
                w.BeginObject().Field("line_index", n.LineIndex);
                if (n.CharPos.HasValue) w.Field("char_pos", n.CharPos.Value);
                w.Field("has_marker", n.HasMarker).Field("body", n.Body ?? "").End();
            }
            byte[] wire = w.End().End().ToBytes();
            int r;
            fixed (byte* p = wire) r = NativeMethods.se_hybrid_session_add_book_rows(_h, p, (UIntPtr)wire.Length);
            if (r != 0) throw Interop.Fail(Interop.LastError());
        }

        /// <summary>Replaces the votes: the lines not yet shown are ranked again at the next page.</summary>
        public void SetVotes(IEnumerable<HybridVote> votes)
        {
            if (votes == null) throw new ArgumentNullException(nameof(votes));
            if (_h.IsClosed) throw new ObjectDisposedException(nameof(HybridSession));
            var w = new WireWriter().BeginArray();
            foreach (var v in votes) w.BeginObject().Field("text", v.Text).Field("relevant", v.Relevant).End();
            byte[] wire = w.End().ToBytes();
            int r;
            fixed (byte* p = wire) r = NativeMethods.se_hybrid_session_set_votes(_h, p, (UIntPtr)wire.Length);
            if (r != 0) throw Interop.Fail(Interop.LastError());
        }

        public void Dispose() => _h.Dispose();
    }

    /// <summary>One book as the host's library holds it now, for <see cref="HybridSearchRequest.RelocateLines"/>:
    /// its rows (line.content, decoded, in (lineIndex, id) order, NULL as empty) and its line_note rows
    /// ((lineIndex, noteIndex) order).</summary>
    public sealed class HybridBookRows
    {
        public HybridBookRows(IReadOnlyList<string> rows, IReadOnlyList<HybridBookNote>? notes = null)
        {
            Rows = rows ?? throw new ArgumentNullException(nameof(rows));
            Notes = notes ?? Array.Empty<HybridBookNote>();
        }
        public IReadOnlyList<string> Rows { get; }
        public IReadOnlyList<HybridBookNote> Notes { get; }
    }

    /// <summary>One line_note row: its line's lineIndex, charPos (null when NULL), hasMarker and decoded body.</summary>
    public sealed class HybridBookNote
    {
        public HybridBookNote(long lineIndex, long? charPos, bool hasMarker, string body)
        {
            LineIndex = lineIndex; CharPos = charPos; HasMarker = hasMarker; Body = body ?? "";
        }
        public long LineIndex { get; }
        public long? CharPos { get; }
        public bool HasMarker { get; }
        public string Body { get; }
    }
}
