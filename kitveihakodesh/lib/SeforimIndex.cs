using System;
using System.Threading;
using System.Collections.Generic;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// A line index on disk. Thread safety: searches may run concurrently from
    /// several threads (each <see cref="Search(SearchOptions)"/> returns its own session);
    /// one writer per index directory (a second <see cref="OpenWriter()"/>, here, on another
    /// SeforimIndex of the same directory or in another process, throws
    /// <see cref="SeforimEngineException"/> with the engine's LockBusy error). See README
    /// "Threading and writers".
    /// </summary>
    public sealed unsafe partial class SeforimIndex : IDisposable
    {
        private readonly IndexHandle _handle;
        private SeforimIndex(IndexHandle handle) { _handle = handle; }
        internal static SeforimIndex Wrap(IndexHandle handle) => new SeforimIndex(handle);

        internal IndexHandle Handle => _handle;

        /// <summary>Ends this object's handle without the waiting close (a shared index's view:
        /// its owner closes the index).</summary>
        internal void DisposeView() => _handle.Dispose();

        /// <summary>The native library's version.</summary>
        public static string NativeVersion { get { NativeAbi.EnsureLoaded(); return Interop.FromUtf8Z(NativeMethods.se_version()); } }

        /// <summary>The native library's build information (C ABI 84), JSON:
        /// <c>{"version", "abi", "git_sha", "target", "profile", "features": {"onnx", "faiss", "semantic_test"}}</c>;
        /// <c>git_sha</c> is the commit it was built from (empty when the build knew none).</summary>
        public static string NativeBuildInfo { get { NativeAbi.EnsureLoaded(); return Interop.FromUtf8Z(NativeMethods.se_build_info()); } }

        /// <summary>
        /// Otzaria's query sanitizer step: every paired reading <c>(X) [Y]</c> becomes
        /// <c> Y </c>, as the engine's query parser does. A host that numbers the query's
        /// words itself (per-word options, per-pair spacing) runs it first.
        /// </summary>
        public static string ReducePairedReadings(string query)
        {
            NativeAbi.EnsureLoaded();
            byte[] q = Interop.ToUtf8(query);
            fixed (byte* p = q)
            {
                IntPtr r = NativeMethods.se_reduce_paired_readings(p, (UIntPtr)q.Length, out UIntPtr n);
                return Interop.TakeBytes(r, n);
            }
        }


        /// <summary>Creates a fresh index in <paramref name="directory"/>, WIPING it.</summary>
        public static SeforimIndex Create(string directory, IndexOptions? options = null)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            byte[] opts = (options ?? new IndexOptions()).ToWire();
            fixed (byte* d = dir)
            fixed (byte* o = opts)
                return new SeforimIndex(Interop.Check(
                    NativeMethods.se_index_create(d, (UIntPtr)dir.Length, o, (UIntPtr)opts.Length)));
        }

        /// <summary>Opens an existing index.</summary>
        public static SeforimIndex Open(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SeforimIndex(Interop.Check(NativeMethods.se_index_open(d, (UIntPtr)dir.Length)));
        }

        /// <summary>Opens an existing index READ-ONLY (ABI 70), for a directory that belongs to another
        /// program: no writer (it throws), no background merge, no sidecar build, nothing written.
        /// Searches and reloads work.</summary>
        public static SeforimIndex OpenReadOnly(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SeforimIndex(Interop.Check(NativeMethods.se_index_open_ex(d, (UIntPtr)dir.Length, 1)));
        }

        /// <summary>Opens an existing index with the host deciding every merge (ABI 83,
        /// <c>SE_OPEN_NO_MERGE</c>): no unfinished background merge restarts at the open (its record
        /// stays for <see cref="StartBackgroundMerge"/>), this handle's writers never merge segments on
        /// their own (only an explicit merge, <see cref="StartBackgroundMerge"/> and a full build's own
        /// merges do), and no page warmer runs after opens and reloads unless <paramref name="warm"/>
        /// (ABI 94, <c>SE_OPEN_WARM</c>: a search handle that leaves merges to the host yet keeps its
        /// first searches warm). <see cref="Open(string)"/> stays the default.</summary>
        public static SeforimIndex OpenNoMerge(string directory, bool warm = false)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SeforimIndex(Interop.Check(NativeMethods.se_index_open_ex(d, (UIntPtr)dir.Length, OpenNoMergeFlag | (warm ? OpenWarmFlag : 0))));
        }

        /// <summary><c>SE_OPEN_NO_MERGE</c> (engine/src/ffi.rs).</summary>
        internal const uint OpenNoMergeFlag = 2;

        /// <summary><c>SE_OPEN_WARM</c> (engine/src/ffi.rs).</summary>
        internal const uint OpenWarmFlag = 4;

        /// <summary>The engine's index format number (ABI 83, <c>se_index_format</c>): the version of
        /// what it writes into an index (the tokenizer's terms, the columns). A host that keeps a built
        /// index stores the value it was built with and rebuilds when this differs
        /// (<c>LineIndexAdapter.IndexFormatVersion</c> is <c>tantivy</c> + this number).</summary>
        public static int EngineIndexFormat
        {
            get
            {
                NativeAbi.EnsureLoaded();
                return (int)NativeMethods.se_index_format();
            }
        }

        /// <summary>Limits the search's worker threads to <paramref name="threads"/> (0 = one per core,
        /// the default; more than the cores = the cores). Process-wide (ABI 83,
        /// <c>se_set_search_threads</c>). Call it before the first search: the threads start then, and
        /// a later different count throws.</summary>
        public static void SetSearchThreads(int threads)
        {
            if (threads < 0) throw new ArgumentOutOfRangeException(nameof(threads), "must be 0 or more");
            NativeAbi.EnsureLoaded();
            Interop.Check(NativeMethods.se_set_search_threads((uint)threads));
        }

        /// <summary><see cref="Open(string)"/> on the thread pool (issue #34): opening reads the
        /// segment metadata and maps the FM sidecar, so a UI thread should not wait on it. A token
        /// cancelled before the open starts returns a cancelled task; a running open is not interrupted.</summary>
        public static System.Threading.Tasks.Task<SeforimIndex> OpenAsync(string directory, CancellationToken ct = default)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            if (ct.IsCancellationRequested) return System.Threading.Tasks.Task.FromCanceled<SeforimIndex>(ct);
            return System.Threading.Tasks.Task.Run(() => Open(directory), ct);
        }

        /// <summary><see cref="Create(string, IndexOptions)"/> on the thread pool (issue #34).</summary>
        public static System.Threading.Tasks.Task<SeforimIndex> CreateAsync(string directory, IndexOptions? options = null,
                                                                            CancellationToken ct = default)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            if (ct.IsCancellationRequested) return System.Threading.Tasks.Task.FromCanceled<SeforimIndex>(ct);
            return System.Threading.Tasks.Task.Run(() => Create(directory, options), ct);
        }

        /// <summary>True when <paramref name="directory"/> holds an index.</summary>
        public static bool Exists(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return NativeMethods.se_index_exists(d, (UIntPtr)dir.Length) == 1;
        }

        private int _positions = -1;

        /// <summary>Whether the index was built with positions: a build option fixed for the index,
        /// read once per handle (<see cref="GetInfo"/> reads the metadata from disk on every call;
        /// issue #55 item 200).</summary>
        public bool HasPositions
        {
            get
            {
                int p = Volatile.Read(ref _positions);
                if (p < 0) Volatile.Write(ref _positions, p = GetInfo().Positions ? 1 : 0);
                return p == 1;
            }
        }

        /// <summary>Line count, build options and the last committed payload.</summary>
        public IndexInfo GetInfo()
        {
            var obj = (Dictionary<string, object?>)Wire.Take(NativeMethods.se_index_info(_handle))!;
            return new IndexInfo
            {
                NumLines = (long)(double)obj["num_lines"]!,
                Positions = (bool)obj["positions"]!,
                KeepMarks = (bool)obj["keep_marks"]!,
                TextParts = obj.TryGetValue("text_parts", out var parts) && parts is bool p && p,
                Payload = obj["payload"] as string,
            };
        }

        /// <summary>Builds the FM-index sidecar over the term dictionary (FtsLib's
        /// FM sidecar): leading-<c>*</c> wildcards (and open-letter words) then run through
        /// it instead of walking the whole dictionary, with identical results.
        /// Needs a single segment: call after <see cref="SeforimIndexWriter.MergeAndClose"/>.
        /// Idempotent. Returns false (nothing built; searches use the walk) when the
        /// index has several segments or no terms. Throws <see cref="SeforimEngineException"/>
        /// (with the reason) when the sidecar cannot be built; a failure is never silent.
        /// Cancelling <paramref name="ct"/> stops it with nothing written and throws
        /// <see cref="OperationCanceledException"/>; searches use the walk.</summary>
        public bool BuildFmSidecar(CancellationToken ct = default)
        {
            ct.ThrowIfCancellationRequested();
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
            int built = NativeMethods.se_index_build_fm_sidecar(_handle, token);
            if (built < 0) throw Interop.Fail(Interop.LastError());
            return built == 1;
        }

        /// <summary>True when a sidecar matching the current single segment exists.</summary>
        public bool HasFmSidecar => NativeMethods.se_index_has_fm_sidecar(_handle) == 1;

        /// <summary>The engine's automatic FM sidecar rebuild (default on): a search that finds the
        /// sidecar of a one-segment index missing or unusable starts one background rebuild.</summary>
        public void SetFmAutoRepair(bool on) => Interop.Check(NativeMethods.se_index_set_fm_auto_repair(_handle, on ? 1 : 0));

        /// <summary>True while the engine's background FM sidecar rebuild runs.</summary>
        public bool FmSidecarRebuilding => NativeMethods.se_index_fm_sidecar_rebuilding(_handle) == 1;

        /// <summary>Why the FM sidecar file cannot be used (the reason behind the search
        /// notice <see cref="SearchInfo.FmSidecarUnusable"/>), "rebuilding: ..." while the engine's
        /// background rebuild runs, "FM sidecar rebuild failed: ..." after it failed, or null
        /// when it is usable or absent with nothing tried. Rebuild it with <see cref="BuildFmSidecar"/>.</summary>
        public string? FmSidecarProblem
        {
            get
            {
                string s = Interop.TakeString(NativeMethods.se_index_fm_sidecar_problem(_handle));
                return s.Length == 0 ? null : s;
            }
        }

        /// <summary>Number of lines in the index (a cheap count: no JSON, no payload), as of
        /// the last commit through this index's writers or the last <see cref="Reload"/>.</summary>
        public long NumLines
        {
            get
            {
                long n = NativeMethods.se_index_num_lines(_handle);
                if (n < 0) throw new SeforimEngineException(Interop.LastError());
                return n;
            }
        }

        /// <summary>Reloads the index's shared reader to the last commit on disk. Needed only
        /// when ANOTHER process (or another <see cref="SeforimIndex"/> on the same directory)
        /// wrote the index; this index's own writers reload it themselves. Running searches
        /// keep their snapshot.</summary>
        public void Reload()
        {
            if (NativeMethods.se_index_reload(_handle) != 0)
                throw new SeforimEngineException(Interop.LastError());
        }

        /// <summary>True when the last commit on disk is not this index's snapshot (another process or
        /// handle committed, merged or deleted since; attached peers included). Cheap; reloads nothing.</summary>
        public bool Changed
        {
            get
            {
                int r = NativeMethods.se_index_changed(_handle);
                if (r < 0) throw Interop.Fail(Interop.LastError());
                return r == 1;
            }
        }

        /// <summary>Reloads (this index and its peers) only when <see cref="Changed"/>; true when it did.
        /// The way to follow another process's updates: call it before a search (throttled).</summary>
        public bool ReloadIfChanged()
        {
            int r = NativeMethods.se_index_reload_if_changed(_handle);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            return r == 1;
        }

        /// <summary>Drops the index's rebuildable caches without closing it (issue #40): the FM
        /// sidecar mapping, compiled user-regex words, the line-search cache and the reader's
        /// segment readers, each reopened lazily by the next search.
        /// Safe while searches run (they keep what they hold); open sessions stay valid. Call it
        /// when idle or under memory pressure.</summary>
        public void ReleaseMemory()
        {
            if (NativeMethods.se_index_release_memory(_handle) != 0)
                throw new SeforimEngineException(Interop.LastError());
        }

        /// <summary>Starts the background full merge after an update (issue #29): its own thread
        /// at background priority merges every segment into one and rebuilds the FM sidecar;
        /// searches go on and switch to the merged segment when it is published. <paramref name="bookOrder"/>
        /// null = a plain merge (positions kept; nothing to do on one segment); not null = a REPACK
        /// in that book order (every position renumbered densely, the re-sort's rules), needed
        /// after an update that changed a book's line count or added / removed a book. The
        /// request is recorded beside the index and restarted by <see cref="Open"/> when it did not
        /// finish. Opening a writer stops it first. Returns false when there is nothing to do.</summary>
        public bool StartBackgroundMerge(long[]? bookOrder = null) => BackgroundMerge(bookOrder, 0) == 1;

        /// <summary>Records a background merge WITHOUT starting it: a host about to write an update
        /// that needs a repack records it first, so a process that ends mid-update still repacks at
        /// the next open or <see cref="StartBackgroundMerge"/>. null keeps a recorded order.</summary>
        public void RecordBackgroundMerge(long[]? bookOrder) => BackgroundMerge(bookOrder, 1);

        private int BackgroundMerge(long[]? bookOrder, uint flags)
        {
            int r;
            if (bookOrder == null)
                r = NativeMethods.se_index_start_background_merge(_handle, null, UIntPtr.Zero, flags);
            else
            {
                var ids = new ulong[Math.Max(1, bookOrder.Length)];
                for (int i = 0; i < bookOrder.Length; i++) ids[i] = (ulong)bookOrder[i];
                fixed (ulong* p = ids) r = NativeMethods.se_index_start_background_merge(_handle, p, (UIntPtr)bookOrder.Length, flags);
            }
            if (r < 0) throw new SeforimEngineException(Interop.LastError());
            return r;
        }

        /// <summary>True while the background merge runs.</summary>
        public bool BackgroundMergeRunning => (BackgroundMergeState() & 1) != 0;

        /// <summary>True while a background merge is recorded and not finished (running,
        /// stopped, failed or interrupted).</summary>
        public bool BackgroundMergePending => (BackgroundMergeState() & 2) != 0;

        private int BackgroundMergeState()
        {
            int s = NativeMethods.se_index_background_merge_state(_handle);
            if (s < 0) throw new SeforimEngineException(Interop.LastError());
            return s;
        }

        /// <summary>Waits for the background merge (blocking); throws its error when it failed.</summary>
        public void WaitBackgroundMerge()
        {
            if (NativeMethods.se_index_wait_background_merge(_handle) != 0)
                throw new SeforimEngineException(Interop.LastError());
        }

        /// <summary>Stops the background merge at its next check; its record stays, so the next open or start
        /// restarts it.</summary>
        public void StopBackgroundMerge()
        {
            if (NativeMethods.se_index_stop_background_merge(_handle) != 0)
                throw new SeforimEngineException(Interop.LastError());
        }

        /// <summary>The stored scope key (same-section scope) of a line, in the index as
        /// searches see it now, or null (no such line).</summary>
        internal long? ScopeOf(long lineId)
        {
            int r = NativeMethods.se_index_scope_of(_handle, (ulong)lineId, out ulong value);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            return r == 0 ? (long?)null : (long)value;
        }

        /// <summary>The stored scope key of the book's line with the greatest position below
        /// <paramref name="position"/>, in the index as searches see it now, or null. Reads two
        /// columns of every line: for a few calls, not one per line.</summary>
        internal long? ScopeBefore(long bookId, long position)
        {
            int r = NativeMethods.se_index_scope_before(_handle, (ulong)bookId, (ulong)position, out ulong value);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            return r == 0 ? (long?)null : (long)value;
        }

        /// <summary>Starts a writer in the AUTO mode (the default, issue #19): one thread per
        /// core in the OS background mode, and a memory budget that follows the machine
        /// (large while idle; the minimum under memory pressure or while the user is active,
        /// the workers flushing their segments to free the buffer).</summary>
        public SeforimIndexWriter OpenWriter()
        {
            return new SeforimIndexWriter(Interop.Check(NativeMethods.se_writer_open_ex(
                _handle, UIntPtr.Zero, UIntPtr.Zero, NativeMethods.SE_WRITER_AUTO)));
        }

        /// <summary>Starts a writer with FIXED resources. <paramref name="heapBytes"/> is the
        /// total indexing memory (at least 15 MB per thread; threads are capped by it);
        /// 0 gives 50 MB per thread, so <paramref name="threads"/> (0 = cores, at most 4)
        /// are always granted. With <paramref name="lowPriority"/>, the indexing threads and
        /// the background merges run in the OS background mode.</summary>
        public SeforimIndexWriter OpenWriter(long heapBytes, int threads = 0, bool lowPriority = false)
        {
            if (threads <= 0) threads = Math.Min(Environment.ProcessorCount, 4);
            if (heapBytes <= 0) heapBytes = threads * 50_000_000L;
            return new SeforimIndexWriter(Interop.Check(NativeMethods.se_writer_open_ex(
                _handle, (UIntPtr)(ulong)heapBytes, (UIntPtr)(uint)threads,
                lowPriority ? NativeMethods.SE_WRITER_LOW_PRIORITY : 0u)));
        }

        /// <summary>Runs a search: every matching line in the search's order (catalog by default), plus the
        /// snippet session for locating their snippets.</summary>
        public SearchSession Search(SearchRequest request)
        {
            byte[] json = request.ToWire();
            fixed (byte* j = json)
                return new SearchSession(Interop.Check(NativeMethods.se_search(_handle, j, (UIntPtr)json.Length)),
                                         request.ContextWords);
        }

        /// <summary>Runs a search given as <see cref="SearchOptions"/> (the public API):
        /// the query string is parsed by FtsLib's rules and each word becomes one walk
        /// with its options.</summary>
        public SearchSession Search(SearchOptions options)
        {
            byte[] json = options.ToWire();
            fixed (byte* j = json)
                return new SearchSession(Interop.Check(NativeMethods.se_search(_handle, j, (UIntPtr)json.Length)),
                                         options.ContextWords);
        }

        /// <summary>
        /// <see cref="Search(SearchOptions)"/> with cancellation (Otzaria's cancel
        /// token): cancelling <paramref name="ct"/> stops the search (checked before
        /// the walks, per segment and every 4096 collected docs) and every later
        /// <see cref="SearchSession.LocateBatch"/> / <see cref="SearchSession.CountBatch"/>
        /// of the returned session (checked per chunk of work). A cancelled call
        /// throws <see cref="OperationCanceledException"/>.
        /// </summary>
        public SearchSession Search(SearchOptions options, CancellationToken ct)
        {
            if (!ct.CanBeCanceled) return Search(options);
            ct.ThrowIfCancellationRequested();
            var token = NativeMethods.se_cancel_token_new();
            var registration = ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
            try
            {
                byte[] json = options.ToWire();
                fixed (byte* j = json)
                    return new SearchSession(
                        Interop.Check(NativeMethods.se_search_cancellable(_handle, j, (UIntPtr)json.Length, token)),
                        options.ContextWords, token, registration);
            }
            catch
            {
                registration.Dispose();
                token.Dispose();
                throw;
            }
        }

        /// <summary>
        /// <see cref="Search(SearchOptions, CancellationToken)"/> that returns as soon as
        /// the first hits are decided (issue #21): on an index with positions the rest
        /// stream in, in the search's order; take them in with
        /// <see cref="SearchSession.Pull"/> (or page through
        /// <see cref="SearchSession.AllHits"/> / <c>HitBatchesAsync</c>, which wait for
        /// each page). Every session call works on the hits taken in so far; the counts
        /// are exact once <see cref="SearchSession.IsComplete"/>. Cancelling
        /// <paramref name="ct"/> stops the stream. On an index without positions a catalog-order
        /// search streams its candidates the same way (each fetched line's text decides it, as
        /// FtsLib's FTS5 stream); with cross-line matching, relevance or generation order the
        /// session is complete at once.
        /// </summary>
        public SearchSession SearchStreaming(SearchOptions options, CancellationToken ct = default)
        {
            ct.ThrowIfCancellationRequested();
            var token = NativeMethods.se_cancel_token_new();
            var registration = ct.CanBeCanceled
                ? ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token)
                : default;
            SearchSession? session = null;
            try
            {
                byte[] json = options.ToWire();
                fixed (byte* j = json)
                    session = new SearchSession(
                        Interop.Check(NativeMethods.se_search_stream(_handle, j, (UIntPtr)json.Length, token)),
                        options.ContextWords, token, registration);
                return session.Streaming();
            }
            catch
            {
                if (session != null) session.Dispose();
                else
                {
                    registration.Dispose();
                    token.Dispose();
                }
                throw;
            }
        }

        /// <summary>
        /// The totals of <paramref name="options"/> (Otzaria's count / countByBook) without its
        /// hits: counted as the query yields its lines when nothing else decides them, else after
        /// the search ran to its end in catalog order. The order, scores and word windows asked for
        /// are ignored. <see cref="SearchCount.Exact"/> false: the totals are every candidate (count
        /// through a search then). Cancelling <paramref name="ct"/> throws
        /// <see cref="OperationCanceledException"/>.
        /// A poor feature, kept for Otzaria's API only: counting is the same work as producing the
        /// hits, so a count beside a search runs the search twice. A host that runs the search takes
        /// its totals from it (<see cref="SearchSession.GetCounts"/>: progressive as the hits stream
        /// in, exact once complete).
        /// </summary>
        public SearchCount Count(SearchOptions options, CancellationToken ct = default)
        {
            if (options == null) throw new ArgumentNullException(nameof(options));
            ct.ThrowIfCancellationRequested();
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.CanBeCanceled
                ? ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token)
                : default;
            byte[] json = options.ToWire();
            IntPtr raw;
            fixed (byte* j = json)
                raw = NativeMethods.se_search_count(_handle, j, (UIntPtr)json.Length, token);
            var o = (Dictionary<string, object?>)Wire.Take(raw, true)!;
            var books = new Dictionary<long, long>();
            foreach (var e in (List<object?>)o["books"]!)
            {
                var pair = (List<object?>)e!;
                books[Json.ToLong(pair[0])] = Json.ToLong(pair[1]);
            }
            var notices = new List<string>();
            foreach (var n in (List<object?>)o["notices"]!) notices.Add((string)n!);
            return new SearchCount(Json.ToLong(o["total"]), books, (bool)o["exact"]!, (bool)o["truncated"]!,
                                   (bool)o["declined"]!, notices);
        }

        /// <summary>Each line's first value of the u64 column <paramref name="field"/> (e.g. a
        /// section or identical-text key per hit, for grouping), aligned with
        /// <paramref name="lineIds"/>: 0 when the line is not in the index, has no value, or the
        /// schema has no such column. The attached peers are read too, as searches see them.</summary>
        public long[] FirstValues(string field, IReadOnlyList<long> lineIds)
        {
            if (field == null) throw new ArgumentNullException(nameof(field));
            if (lineIds == null) throw new ArgumentNullException(nameof(lineIds));
            byte[] f = Interop.ToUtf8(field);
            var keys = new ulong[Math.Max(1, lineIds.Count)];
            for (int i = 0; i < lineIds.Count; i++) keys[i] = checked((ulong)lineIds[i]);
            var values = new ulong[Math.Max(1, lineIds.Count)];
            fixed (byte* fp = f.Length == 0 ? new byte[1] : f)
            fixed (ulong* k = keys)
            fixed (ulong* v = values)
                Interop.Check(NativeMethods.se_index_first_values(_handle, fp, (UIntPtr)f.Length, k, (UIntPtr)lineIds.Count, v));
            var result = new long[lineIds.Count];
            for (int i = 0; i < result.Length; i++) result[i] = (long)values[i];
            return result;
        }

        /// <summary>Closes the index and WAITS until nothing of it runs on (ABI 89,
        /// <c>se_index_close_wait</c>): its FM sidecar repair, background merge, page warmer and search
        /// streams are cancelled and joined, so no file in its folder changes after it returns. Use it
        /// before deleting or replacing the folder. Blocking (a plain merge already running finishes
        /// first): dispose off the UI thread. Dispose writers and sessions first (a session still open
        /// ends as cancelled). The finalizer's close never waits. An index owned by a
        /// <see cref="SharedSeforimIndex"/> is closed by it, not here.</summary>
        public void Dispose()
        {
            _handle.WaitOnRelease = true;
            _handle.Dispose();
            // a native call on another thread still holds the handle: the close runs when it
            // returns; wait for it, so no file changes after this returns (issue #55 item 204)
            _handle.WaitReleased();
        }
    }

    /// <summary>What a re-sort (<see cref="SeforimIndexWriter.ResortAndClose"/>) is doing.</summary>
    public enum ResortStage
    {
        /// <summary>Not started yet.</summary>
        NotStarted = 0,
        /// <summary>Reading the lines' books and positions, building the new order.</summary>
        Plan = 1,
        /// <summary>Writing the postings (Done / Total terms).</summary>
        Postings = 2,
        /// <summary>Writing the doc store.</summary>
        Store = 3,
        /// <summary>Writing the per-line fields (position rewritten).</summary>
        FastFields = 4,
        /// <summary>Publishing the new segment, removing the old one.</summary>
        Publish = 5,
        /// <summary>Rebuilding the FM-index sidecar.</summary>
        FmSidecar = 6,
        /// <summary>Finished (Done = lines).</summary>
        Done = 7,
    }

    /// <summary>A re-sort progress report.</summary>
    public readonly struct ResortProgress
    {
        /// <summary>A report.</summary>
        public ResortProgress(ResortStage stage, long done, long total) { Stage = stage; Done = done; Total = total; }
        /// <summary>The stage.</summary>
        public ResortStage Stage { get; }
        /// <summary>Work done in the stage.</summary>
        public long Done { get; }
        /// <summary>The stage's total work (an upper bound for postings).</summary>
        public long Total { get; }
    }

    /// <summary>Adds, deletes and commits lines. Not thread-safe.</summary>
    public sealed unsafe partial class SeforimIndexWriter : IDisposable
    {
        private readonly WriterHandle _handle;

        internal SeforimIndexWriter(WriterHandle handle)
        {
            _handle = handle;
        }

        /// <summary>The current memory budget per indexing thread, in bytes (it moves in
        /// the auto mode).</summary>
        public long MemoryBudgetPerThread => (long)NativeMethods.se_writer_memory_budget(_handle);

        /// <summary>Queues a line. Not visible to searches until <see cref="Commit"/>. Its scope
        /// key (same-section scope) is <see cref="LineDocument.ScopeKey"/> (the caller's section
        /// rule); unset, the line is a scope of its own.</summary>
        public void Add(in LineDocument line)
        {
            byte[] text = Interop.ToUtf8(line.IndexedText);
            uint flags = (line.NoCross ? NativeMethods.SE_LINE_NO_CROSS : 0u)
                         | (line.ScopeKey.HasValue ? NativeMethods.SE_LINE_HAS_SCOPE_KEY : 0u);
            fixed (byte* t = text)
                Interop.Check(NativeMethods.se_writer_add_line(_handle, (ulong)line.LineId, (ulong)line.Position,
                    (ulong)line.BookId, (ulong)(line.ScopeKey ?? 0), flags, t, (UIntPtr)text.Length));
        }

        /// <summary>The stored scope key of a line as of the last commit (lines queued or
        /// deleted since are not seen), or null: what a host's section rule continues from.</summary>
        public long? ScopeOf(long lineId)
        {
            int r = NativeMethods.se_writer_scope_of(_handle, (ulong)lineId, out ulong value);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            return r == 0 ? (long?)null : (long)value;
        }

        /// <summary>The stored scope key of the book's line with the greatest position below
        /// <paramref name="position"/> as of the last commit, or null.</summary>
        public long? ScopeBefore(long bookId, long position)
        {
            int r = NativeMethods.se_writer_scope_before(_handle, (ulong)bookId, (ulong)position, out ulong value);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            return r == 0 ? (long?)null : (long)value;
        }

        /// <summary>Queues deletion of a line. An update is Delete + Add.</summary>
        public void Delete(long lineId) => Interop.Check(NativeMethods.se_writer_delete(_handle, (ulong)lineId));

        /// <summary>Queues deletion of every line of a book (issue #29, a per-book update: delete
        /// the book, add its new lines, then ONE commit). Lines added after this call are kept.</summary>
        public void DeleteBook(long bookId)
        {
            Interop.Check(NativeMethods.se_writer_delete_book(_handle, (ulong)bookId));
        }

        /// <summary>Commits; <paramref name="payload"/> is stored atomically with the
        /// documents (read back via <see cref="SeforimIndex.GetInfo"/>).</summary>
        public void Commit(string? payload = null)
        {
            if (payload == null)
            {
                Interop.Check(NativeMethods.se_writer_commit(_handle, null, UIntPtr.Zero));
                return;
            }
            byte[] p = Interop.ToUtf8(payload);
            fixed (byte* pp = p.Length == 0 ? new byte[1] : p)
                Interop.Check(NativeMethods.se_writer_commit(_handle, pp, (UIntPtr)p.Length));
        }

        /// <summary>Drops everything queued since the last commit.</summary>
        public void Rollback() => Interop.Check(NativeMethods.se_writer_rollback(_handle));

        /// <summary>Commits pending adds and deletes (keeping the last payload), merges
        /// all segments into one (for a shipped, read-mostly index) and closes the writer.
        /// Cancelling <paramref name="ct"/> stops the merge at its next check: the index keeps its
        /// segments and its last commit, the writer is closed, and <see cref="OperationCanceledException"/> is
        /// thrown. Cancelled before the call: nothing starts and the writer stays open.</summary>
        public void MergeAndClose(CancellationToken ct = default)
        {
            ct.ThrowIfCancellationRequested();
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
            Interop.Check(NativeMethods.se_writer_merge_and_close(_handle.Detach(), token));
        }

        /// <summary>
        /// Re-sorts the index into a new catalog order and closes the writer (optional; a
        /// build never needs it). <paramref name="bookOrder"/> = every indexed book id in the
        /// new catalog order (books without lines may appear; indexed books not listed go
        /// last in their old order; a book listed twice throws). Each book keeps its lines in their order and spacing; books
        /// are packed from position 0 in the new order. One reordering merge, published
        /// atomically (a resume from a page of the old order then fails as stale); the FM
        /// sidecar is rebuilt. Cancelling <paramref name="ct"/> before the publish leaves the
        /// old index and throws <see cref="OperationCanceledException"/>.
        /// <paramref name="progress"/> gets a report about every 250 ms. Blocking (see
        /// <see cref="ResortAndCloseAsync"/>); runs at background priority when the writer
        /// does. Disk: about twice the index size at the peak. Returns the number of lines.
        /// A null or negative book id, or <paramref name="ct"/> cancelled before the call, throws
        /// without starting and leaves the writer open.
        /// </summary>
        public long ResortAndClose(IReadOnlyList<long> bookOrder, IProgress<ResortProgress>? progress = null,
                                   CancellationToken ct = default)
        {
            if (bookOrder == null) throw new ArgumentNullException(nameof(bookOrder));
            ct.ThrowIfCancellationRequested();
            var ids = new ulong[bookOrder.Count];
            for (int i = 0; i < ids.Length; i++) ids[i] = checked((ulong)bookOrder[i]);
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
            IntPtr cell = NativeMethods.se_resort_progress_new();
            Timer? timer = null;
            try
            {
                if (progress != null)
                    timer = new Timer(_ => Report(cell, progress), null, 250, 250);
                long lines;
                fixed (ulong* p = ids)
                    lines = NativeMethods.se_writer_resort_and_close(_handle.Detach(), p, (UIntPtr)ids.Length, token, cell);
                if (lines < 0) throw Interop.Fail(Interop.LastError());
                return lines;
            }
            finally
            {
                if (timer != null)
                {
                    using var stopped = new ManualResetEvent(false);
                    if (timer.Dispose(stopped)) stopped.WaitOne();
                    if (progress != null) Report(cell, progress);
                }
                NativeMethods.se_resort_progress_free(cell);
            }
        }

        /// <summary><see cref="ResortAndClose"/> on the thread pool.</summary>
        public System.Threading.Tasks.Task<long> ResortAndCloseAsync(IReadOnlyList<long> bookOrder,
            IProgress<ResortProgress>? progress = null, CancellationToken ct = default) =>
            System.Threading.Tasks.Task.Run(() => ResortAndClose(bookOrder, progress, ct));

        private static void Report(IntPtr cell, IProgress<ResortProgress> progress)
        {
            if (NativeMethods.se_resort_progress_get(cell, out uint stage, out ulong done, out ulong total) == 0)
                progress.Report(new ResortProgress((ResortStage)stage, (long)done, (long)total));
        }

        /// <summary><see cref="Dispose"/> that WAITS for the writer's merges still running (ABI 83,
        /// <c>se_writer_close_wait</c>), so their files are released when it returns (on Windows a file a
        /// merge holds cannot be deleted or replaced). Anything uncommitted is discarded. Blocking.
        /// Throws when a merge failed, e.g. disk full (every commit is kept, its segments stay unmerged; the
        /// writer is closed either way); closed already: a no-op.</summary>
        public void CloseAndWait()
        {
            if (_handle.IsClosed || _handle.IsInvalid) return;
            Interop.Check(NativeMethods.se_writer_close_wait(_handle.Detach()));
        }

        /// <summary>Closes the writer, discarding anything uncommitted.</summary>
        public void Dispose() => _handle.Dispose();
    }
}
