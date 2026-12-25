using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// One search: every matching line (catalog order) and the snippet state —
    /// the groups' matched words (prepared once), the word-distance / order
    /// filters, and the search's term table. Not thread-safe: use one session
    /// per thread, or lock.
    /// </summary>
    public sealed unsafe class SearchSession : IDisposable
    {
        private readonly SearchHandle _handle;
        internal SearchHandle Handle => _handle;

        private readonly CancelTokenHandle? _cancel;
        private CancellationTokenRegistration _registration;

        internal SearchSession(SearchHandle handle, int contextWords)
            : this(handle, contextWords, null, default) { }

        internal SearchSession(SearchHandle handle, int contextWords, CancelTokenHandle? cancel,
                               CancellationTokenRegistration registration)
        {
            _cancel = cancel;
            _registration = registration;
            _handle = handle;
            ContextWords = contextWords;
            HitCount = (long)NativeMethods.se_search_hit_count(_handle);
        }

        /// <summary>Words of context per side this search locates with.</summary>
        public int ContextWords { get; }

        /// <summary>Number of matching lines taken in so far (all of them unless the
        /// search streams, see <see cref="Pull"/>). On an index without positions some
        /// may still fail the snippet filters; on an index with positions every hit
        /// passes (issue #21).</summary>
        public long HitCount { get; private set; }

        /// <summary>True once every hit is in: <see cref="HitCount"/> is final and
        /// <see cref="GetCounts"/> exact. Always true unless the search streams
        /// (<see cref="SeforimIndex.SearchStreaming(SearchOptions, CancellationToken)"/>).</summary>
        public bool IsComplete { get; private set; } = true;

        /// <summary>
        /// A streamed search (issue #21): takes in the hits decided so far, waiting until
        /// at least <paramref name="minHits"/> are in, the search is complete, or
        /// <paramref name="timeoutMs"/> passes (negative: no limit; 0: only what has
        /// arrived). Returns <see cref="IsComplete"/>. A cancelled search throws
        /// <see cref="OperationCanceledException"/>.
        /// </summary>
        public bool Pull(long minHits, int timeoutMs = -1)
        {
            if (IsComplete) return true;
            int r = NativeMethods.se_search_stream_pull(_handle, (ulong)Math.Max(0, minHits), timeoutMs);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            HitCount = (long)NativeMethods.se_search_hit_count(_handle);
            IsComplete = r == 1;
            return IsComplete;
        }

        /// <summary>A count can end the search: a request with the engine's max_hits keeps at
        /// most that many matching lines (this package sends none), the hits past the last
        /// one go and the search is complete and truncated (<see cref="GetInfo"/>).</summary>
        private void AfterCount()
        {
            if (!IsComplete)
            {
                // take in what arrived (the count may have ended the stream), then the count
                int r = NativeMethods.se_search_stream_pull(_handle, 0, 0);
                if (r < 0) throw Interop.Fail(Interop.LastError());
                IsComplete = r == 1;
            }
            HitCount = (long)NativeMethods.se_search_hit_count(_handle);
        }

        internal SearchSession Streaming()
        {
            IsComplete = false;
            Pull(0, 0);
            return this;
        }

        /// <summary>Hits [<paramref name="offset"/>, offset+count), in the search's order (the request's <c>order</c>; catalog by default).</summary>
        public PlacedHit[] GetHits(long offset, int count)
        {
            if (count <= 0 || offset >= HitCount) return Array.Empty<PlacedHit>();
            count = (int)Math.Min(count, HitCount - offset);
            var raw = new ulong[count * 3];
            var next = new ulong[count];
            ulong copied;
            fixed (ulong* r = raw)
                copied = NativeMethods.se_search_copy_hits(_handle, (ulong)offset, (ulong)count, r);
            fixed (ulong* n = next)
                NativeMethods.se_search_copy_next_lines(_handle, (ulong)offset, (ulong)count, n);
            // the opt-in score (SearchOptions.WithScores): copied only when the search has scores
            var scores = new float[count];
            ulong scored;
            fixed (float* s = scores)
                scored = NativeMethods.se_search_copy_scores(_handle, (ulong)offset, (ulong)count, s);
            var hits = new PlacedHit[(int)copied];
            for (int i = 0; i < hits.Length; i++)
            {
                int b = i * 3;
                long? nextLine = next[i] == ulong.MaxValue ? null : (long?)next[i];
                hits[i] = new PlacedHit((long)raw[b], (long)raw[b + 1], (long)raw[b + 2], nextLine,
                    (ulong)i < scored ? (float?)scores[i] : null);
            }
            return hits;
        }

        /// <summary>
        /// The token positions of the matched words that form each listed line's match,
        /// read from the index positions with no text. Lazy: computed only for the lines
        /// asked (e.g. the visible rows); costs nothing for <see cref="GetHits"/> or for
        /// searches that never call it. Needs an index with positions
        /// (<see cref="SearchOptions"/>.Positions, on by default); otherwise throws.
        /// <para>A position is the 0-based ordinal of a token in the line's indexed text
        /// as the index tokenizer counts them: every word the tokenizer emits, in order,
        /// the first one 0 (the numbering of the postings and of <see cref="WordWindow"/>).
        /// Map it to the page's words by tokenizing the same text the same way.</para>
        /// <para>Each entry holds the sorted, distinct positions of the matched tokens of
        /// the line's best window (the one the snippet picks, tightest in words): for a
        /// phrase / near / distance / ordered match only the occurrences that form it; for a
        /// one-word query the single occurrence chosen. Wildcard, prefix, fuzzy and
        /// expansion words count by the index terms their walks matched. The first way of
        /// matching that passes wins (main query, then phrase alternatives).</para>
        /// <para>Null entry: the line is not in the index, or its match exists only across
        /// a line break (a cross-line hit has no in-line window).</para>
        /// </summary>
        public int[]?[] HitPositions(IReadOnlyList<long> lineIds)
        {
            int n = lineIds.Count;
            var results = new int[]?[n];
            if (n == 0) return results;
            var ids = new ulong[n];
            for (int i = 0; i < n; i++) ids[i] = (ulong)lineIds[i];
            uint[] data;
            fixed (ulong* ip = ids)
                data = Interop.TakeBuffer(NativeMethods.se_search_hit_positions(_handle, ip, (UIntPtr)n));
            int at = 0;
            for (int i = 0; i < n; i++)
            {
                uint count = data[at++];
                if (count == uint.MaxValue) continue;
                var p = new int[count];
                for (int k = 0; k < p.Length; k++) p[k] = (int)data[at++];
                results[i] = p;
            }
            return results;
        }

        /// <summary>
        /// The term ids of each line's snippet marks, in document order, read from the index
        /// positions with no text (<c>se_search_window_terms</c>; lazy: only the lines asked; an
        /// index with positions, else throws). The marks <see cref="LocateLines"/> gives the same
        /// line, numbered in this session's term table (<see cref="TakeNewTerms"/>): what a host
        /// derives from which words matched and in what order (a relevance key) needs no text.
        /// Null entry: as <see cref="HitPositions"/>.
        /// </summary>
        public int[]?[] WindowTerms(IReadOnlyList<long> lineIds)
        {
            int n = lineIds.Count;
            var results = new int[]?[n];
            if (n == 0) return results;
            var ids = new ulong[n];
            for (int i = 0; i < n; i++) ids[i] = (ulong)lineIds[i];
            uint[] data;
            fixed (ulong* ip = ids)
                data = Interop.TakeBuffer(NativeMethods.se_search_window_terms(_handle, ip, (UIntPtr)n));
            int at = 0;
            for (int i = 0; i < n; i++)
            {
                uint count = data[at++];
                if (count == uint.MaxValue) continue;
                var t = new int[count];
                for (int k = 0; k < t.Length; k++) t[k] = (int)data[at++];
                results[i] = t;
            }
            return results;
        }

        /// <summary>Every hit, in the search's order (a streamed search's hits as they
        /// arrive, waiting for each page).</summary>
        public IEnumerable<PlacedHit> AllHits(int pageSize = 4096)
        {
            for (long offset = 0; ; offset += pageSize)
            {
                if (offset + pageSize > HitCount) Pull(offset + pageSize);
                if (offset >= HitCount) yield break;
                foreach (var hit in GetHits(offset, pageSize))
                    yield return hit;
            }
        }

        /// <summary>
        /// Locates the snippets of a batch of matched lines' texts. Null entries
        /// are lines that do not pass (not all groups, wrong order, or too far
        /// apart). Offsets are into each text.
        /// </summary>
        public Snippet?[] LocateBatch(IReadOnlyList<string> texts)
        {
            int n = texts.Count;
            var results = new Snippet?[n];
            if (n == 0) return results;

            uint[] data = WithTexts(texts, (p, l) =>
                Interop.TakeBuffer(NativeMethods.se_search_locate_batch(_handle, p, l, (UIntPtr)n)));
            int at = 0;
            for (int i = 0; i < n; i++)
            {
                if (data[at++] == 0) continue;
                results[i] = Snippet.Read(data, ref at);
            }
            return results;
        }

        /// <summary>
        /// Locates a batch of hits given as their LINES: each hit is its matched line and,
        /// for a short window, its neighbour lines (document order), located over the
        /// non-empty texts joined by single spaces (offsets into that joined text, as
        /// FtsLib's JoinWithNeighbourLines). <see cref="HitLines.HitIndex"/> is the hit's
        /// index in this search's hits (-1 when unknown). On an index with positions the
        /// engine reads the matched words from the postings instead of searching every
        /// word of the text (faster, same snippets); otherwise it is <see cref="LocateBatch"/>
        /// on the joined texts. Cross-line pairs go through <see cref="LocatePairs"/>.
        /// </summary>
        public Snippet?[] LocateLines(IReadOnlyList<HitLines> hits)
        {
            int n = hits.Count;
            var results = new Snippet?[n];
            if (n == 0) return results;
            var hitIndexes = new long[n];
            var counts = new UIntPtr[n];
            var texts = new List<string>();
            var ids = new List<ulong>();
            for (int h = 0; h < n; h++)
            {
                hitIndexes[h] = hits[h].HitIndex;
                var lines = hits[h].Lines;
                counts[h] = (UIntPtr)lines.Count;
                foreach (var line in lines)
                {
                    ids.Add((ulong)line.LineId);
                    texts.Add(line.Text ?? string.Empty);
                }
            }
            var idArray = ids.ToArray();
            uint[] data;
            fixed (long* hp = hitIndexes)
            fixed (UIntPtr* cp = counts)
            fixed (ulong* ip = idArray)
            {
                long* hpp = hp;
                UIntPtr* cpp = cp;
                ulong* ipp = ip;
                data = WithTexts(texts, (p, l) =>
                    Interop.TakeBuffer(NativeMethods.se_search_locate_lines(_handle, hpp, cpp, (UIntPtr)n, ipp, p, l)));
            }
            int at = 0;
            for (int i = 0; i < n; i++)
            {
                if (data[at++] == 0) continue;
                results[i] = Snippet.Read(data, ref at);
            }
            return results;
        }

        /// <summary>
        /// <see cref="LocateBatch"/> for hits given with their next line's text (cross-line
        /// matching: null for a hit without <see cref="PlacedHit.NextLineId"/>). The line alone
        /// is tried first; a cross-line snippet has <see cref="Snippet.BreakAt"/> and offsets
        /// into <c>text + "\n" + next</c>.
        /// </summary>
        public Snippet?[] LocatePairs(IReadOnlyList<string> texts, IReadOnlyList<string?> nextTexts)
        {
            int n = texts.Count;
            if (n == 0) return Array.Empty<Snippet?>();
            return Snippet.ReadPairs(WithPairs(texts, nextTexts, (p, l, np, nl) =>
                Interop.TakeBuffer(NativeMethods.se_search_locate_pairs(_handle, p, l, np, nl, (UIntPtr)n))), n);
        }

        /// <summary>
        /// The word-level descriptors of hits [<paramref name="offset"/>, offset+count), in hit
        /// order (<see cref="SearchOptions.WordWindows"/>): the best window decided from the index
        /// positions, no text read (during the search when a rule of it needs the positions, else
        /// read now for these hits only). Empty when the search did not keep them.
        /// </summary>
        public WordWindow[] GetWordWindows(long offset, int count)
        {
            if (count <= 0 || offset >= HitCount) return Array.Empty<WordWindow>();
            count = (int)Math.Min(count, HitCount - offset);
            var raw = new uint[count * 3];
            ulong copied;
            fixed (uint* r = raw)
                copied = NativeMethods.se_search_copy_windows(_handle, (ulong)offset, (ulong)count, r);
            var windows = new WordWindow[(int)copied];
            for (int i = 0; i < windows.Length; i++)
                windows[i] = new WordWindow(raw[3 * i], raw[3 * i + 1], raw[3 * i + 2]);
            return windows;
        }

        /// <summary>
        /// <see cref="GetWordWindows"/>, each with its window's own matched words: term ids of this
        /// session's table (<see cref="TakeNewTerms"/>) in word order, no context word whatever
        /// <see cref="ContextWords"/> is (<see cref="Snippet.WindowTerms"/>); both come from one read
        /// of the hit's positions. A <see cref="WordWindow.None"/> hit (a cross-line pair) has none.
        /// </summary>
        public (WordWindow Window, int[] Terms)[] GetWindowWords(long offset, int count)
        {
            if (count <= 0 || offset >= HitCount) return Array.Empty<(WordWindow, int[])>();
            uint[] data = Interop.TakeBuffer(NativeMethods.se_search_window_words(_handle, (ulong)offset, (ulong)count));
            var results = new List<(WordWindow, int[])>();
            for (int at = 0; at < data.Length;)
            {
                var window = new WordWindow(data[at], data[at + 1], data[at + 2]);
                int terms = (int)data[at + 3];
                at += 4;
                results.Add((window, Snippet.Ints(data, ref at, terms)));
            }
            return results.ToArray();
        }

        /// <summary>
        /// This search's matcher as bytes: all that <see cref="Highlighter.Open"/> needs to locate and
        /// mark the texts of its hits later, with no index and no new search. Whole as soon as the
        /// search returned (a streamed one too). They hold a format version of their own: keep them
        /// as long as the hits, and search again when a newer engine refuses them.
        /// </summary>
        public byte[] SaveMatcher()
        {
            UIntPtr len;
            IntPtr bytes = NativeMethods.se_search_save_matcher(_handle, &len);
            return Interop.TakeRawBytes(bytes, len);
        }

        /// <summary>
        /// Turns word-level descriptors plus the hits' texts into final snippets WITHOUT searching
        /// for the window again: only the context, the marks and the UTF-16 offsets are computed
        /// (the same snippet <see cref="LocatePairs"/> gives). A hit whose descriptor is
        /// <see cref="WordWindow.None"/> (a cross-line pair) is located as <see cref="LocatePairs"/>
        /// does. Null: the text disagrees with the positions.
        /// </summary>
        public Snippet?[] FinishWindows(IReadOnlyList<WordWindow> windows, IReadOnlyList<string> texts,
                                        IReadOnlyList<string?>? nextTexts = null)
        {
            int n = texts.Count;
            if (windows.Count != n) throw new ArgumentException("one window per text");
            if (n == 0) return Array.Empty<Snippet?>();
            var flat = new uint[3 * n];
            for (int i = 0; i < n; i++)
            {
                flat[3 * i] = windows[i].Matcher;
                flat[3 * i + 1] = windows[i].Left;
                flat[3 * i + 2] = windows[i].Right;
            }
            return Snippet.ReadPairs(WithPairs(texts, nextTexts ?? new string?[n], (p, l, np, nl) =>
            {
                fixed (uint* w = flat)
                    return Interop.TakeBuffer(NativeMethods.se_search_finish_windows(_handle, w, p, l, np, nl, (UIntPtr)n));
            }), n);
        }

        /// <summary><see cref="CountBatch"/> for hits given with their next line's text.</summary>
        public long CountBatchPairs(IReadOnlyList<string> texts, IReadOnlyList<string?> nextTexts)
        {
            long passed = WithPairs(texts, nextTexts, (p, l, np, nl) =>
                NativeMethods.se_search_count_batch_pairs(_handle, p, l, np, nl, (UIntPtr)texts.Count));
            if (passed < 0) throw Interop.Fail(Interop.LastError());
            AfterCount();
            return passed;
        }

        internal delegate T PairsCall<T>(IntPtr* texts, UIntPtr* lens, IntPtr* nextTexts, UIntPtr* nextLens);

        internal static T WithPairs<T>(IReadOnlyList<string> texts, IReadOnlyList<string?> nextTexts, PairsCall<T> call)
        {
            if (nextTexts.Count != texts.Count) throw new ArgumentException("one next text (or null) per text");
            int n = nextTexts.Count;
            var pins = new GCHandle[n];
            var ptrs = new IntPtr[n];
            var lens = new UIntPtr[n];
            try
            {
                for (int i = 0; i < n; i++)
                {
                    if (nextTexts[i] == null) continue;
                    byte[] bytes = Interop.ToUtf8(nextTexts[i]!);
                    if (bytes.Length == 0) bytes = new byte[1] { 0 };
                    pins[i] = GCHandle.Alloc(bytes, GCHandleType.Pinned);
                    ptrs[i] = pins[i].AddrOfPinnedObject();
                    lens[i] = (UIntPtr)(nextTexts[i]!.Length == 0 ? 0 : bytes.Length);
                }
                fixed (IntPtr* np = ptrs)
                fixed (UIntPtr* nl = lens)
                {
                    IntPtr* npp = np;
                    UIntPtr* nll = nl;
                    return WithTexts(texts, (p, l) => call(p, l, npp, nll));
                }
            }
            finally
            {
                foreach (var pin in pins)
                    if (pin.IsAllocated) pin.Free();
            }
        }

        internal delegate T TextsCall<T>(IntPtr* texts, UIntPtr* lens);

        /// <summary>Pins the texts as UTF-8 and passes them as pointer + length arrays.</summary>
        internal static T WithTexts<T>(IReadOnlyList<string> texts, TextsCall<T> call)
        {
            int n = texts.Count;
            var pins = new GCHandle[n];
            var ptrs = new IntPtr[n];
            var lens = new UIntPtr[n];
            try
            {
                for (int i = 0; i < n; i++)
                {
                    byte[] bytes = Interop.ToUtf8(texts[i]);
                    pins[i] = GCHandle.Alloc(bytes, GCHandleType.Pinned);
                    ptrs[i] = pins[i].AddrOfPinnedObject();
                    lens[i] = (UIntPtr)bytes.Length;
                }
                fixed (IntPtr* p = ptrs)
                fixed (UIntPtr* l = lens)
                    return call(p, l);
            }
            finally
            {
                foreach (var pin in pins)
                    if (pin.IsAllocated) pin.Free();
            }
        }

        /// <summary>
        /// True when the exact count needs the hits' texts (FtsLib's distance /
        /// order, proximity on an index without positions, the text-level
        /// negative): feed them with <see cref="CountBatch"/>. False: every hit
        /// passes and <see cref="GetCounts"/> is exact at once, no text read.
        /// </summary>
        public bool CountNeedsText
        {
            get
            {
                int r = NativeMethods.se_search_count_needs_text(_handle);
                if (r < 0) throw Interop.Fail(Interop.LastError());
                return r != 0;
            }
        }

        /// <summary>
        /// Counts the next <c>texts.Count</c> hits (hit order, continuing
        /// from the previous call) from their texts, across all cores: the
        /// lines that pass every filter are added to the exact totals. Returns
        /// how many passed.
        /// </summary>
        public long CountBatch(IReadOnlyList<string> texts)
        {
            long passed = WithTexts(texts, (p, l) =>
                NativeMethods.se_search_count_batch(_handle, p, l, (UIntPtr)texts.Count));
            if (passed < 0) throw Interop.Fail(Interop.LastError());
            AfterCount();
            return passed;
        }

        /// <summary>The exact totals so far: all lines and per book id
        /// (Otzaria's count / countByBook). <see cref="HitCounts.Exact"/> once
        /// every hit is counted.</summary>
        public HitCounts GetCounts()
        {
            var o = (Dictionary<string, object?>)Wire.Take(NativeMethods.se_search_counts(_handle), true)!;
            var books = new Dictionary<long, long>();
            foreach (var e in (List<object?>)o["books"]!)
            {
                var pair = (List<object?>)e!;
                books[Json.ToLong(pair[0])] = Json.ToLong(pair[1]);
            }
            return new HitCounts((long)(double)o["total"]!, books, (long)(double)o["validated"]!, (bool)o["exact"]!);
        }

        /// <summary>How the search was served: its <see cref="SearchInfo.Notices"/>
        /// (not errors; e.g. <see cref="SearchInfo.FmSidecarUnusable"/>) and
        /// whether a walk hit its cap (<see cref="SearchInfo.Truncated"/>).</summary>
        public SearchInfo GetInfo()
        {
            var o = (Dictionary<string, object?>)Wire.Take(NativeMethods.se_search_info(_handle))!;
            var notices = new List<string>();
            foreach (var n in (List<object?>)o["notices"]!) notices.Add((string)n!);
            return new SearchInfo(notices, (bool)o["truncated"]!,
                o.TryGetValue("order_stamp", out var stamp) ? (string?)stamp ?? "" : "",
                o.TryGetValue("declined", out var declined) && declined is bool d && d);
        }

        /// <summary>Locates one matched line's snippet (see <see cref="LocateBatch"/>).</summary>
        public Snippet? Locate(string text) => LocateBatch(new[] { text })[0];

        /// <summary>Each of the request's word groups' matched index terms (the walks' terms),
        /// aligned with the query's groups (one per query word); a group that matched nothing
        /// or was not searched is empty.</summary>
        public List<List<string>> GetGroupTerms()
        {
            var groups = (List<object?>)Wire.Take(NativeMethods.se_search_group_terms(_handle))!;
            var result = new List<List<string>>(groups.Count);
            foreach (var g in groups)
            {
                var terms = (List<object?>)g!;
                var list = new List<string>(terms.Count);
                foreach (var t in terms) list.Add((string)t!);
                result.Add(list);
            }
            return result;
        }

        /// <summary>Terms added to the term table since the previous call, in id
        /// order (ids continue from the previous call). A mark's termId indexes
        /// the concatenation of every call's result.</summary>
        public List<string> TakeNewTerms()
        {
            return Terms(NativeMethods.se_search_take_new_terms(_handle));
        }

        internal static List<string> Terms(IntPtr wire)
        {
            var list = (List<object?>)Wire.Take(wire)!;
            var terms = new List<string>(list.Count);
            foreach (var o in list) terms.Add((string)o!);
            return terms;
        }

        public void Dispose()
        {
            _handle.Dispose();
            _registration.Dispose();   // waits for a running cancel callback
            _cancel?.Dispose();
        }
    }

    /// <summary>How a search was served (<see cref="SearchSession.GetInfo"/>).</summary>
    public sealed class SearchInfo
    {
        /// <summary>Notice: the index's FM sidecar file is corrupt, truncated or built over
        /// another dictionary; leading-<c>*</c> and fuzzy words ran as walks (same hits,
        /// slower). Rebuild it with <see cref="SeforimIndex.BuildFmSidecar"/>.</summary>
        public const string FmSidecarUnusable = "fm_sidecar_unusable";

        public SearchInfo(IReadOnlyList<string> notices, bool truncated, string orderStamp = "", bool declined = false)
        {
            Notices = notices;
            Truncated = truncated;
            OrderStamp = orderStamp;
            Declined = declined;
        }

        /// <summary>The index could not answer exactly and gave no hit (issue G-K1):
        /// <see cref="SearchOptions.DeclineOverCap"/> with a word over its cap, or a
        /// <see cref="SearchOptions.Substring"/> word with no indexable term or no FM sidecar.
        /// The host reads the lines itself.</summary>
        public bool Declined { get; }

        /// <summary>The identity of the catalog order the hits' positions belong to (the
        /// index snapshot searched). Pass it as <see cref="SearchOptions.ResumeStamp"/> with
        /// <see cref="SearchOptions.AfterPosition"/> to resume safely (issue #12).</summary>
        public string OrderStamp { get; }

        /// <summary>Notices about the search (not errors), e.g. <see cref="FmSidecarUnusable"/>.</summary>
        public IReadOnlyList<string> Notices { get; }

        /// <summary>A walk (any word, alternative or negative word) hit its expansion
        /// cap (<see cref="SearchOptions.MaxExpandedTerms"/>, default 2000, one cap across all
        /// segments): terms beyond it were not searched.</summary>
        public bool Truncated { get; }
    }
}
