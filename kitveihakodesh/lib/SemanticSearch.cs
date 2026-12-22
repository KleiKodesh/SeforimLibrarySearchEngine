using System;
using System.Collections.Generic;
using System.Globalization;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search.Semantic
{
    /// <summary>An error of a SeforimSemanticSearch call, with the API's error kind.</summary>
    public sealed class SemanticSearchException : Exception
    {
        internal SemanticSearchException(string message, string kind, IReadOnlyDictionary<string, object?> detail) : base(message)
        {
            Kind = kind;
            Detail = detail;
        }

        /// <summary>invalid, not_found, engine, update, io, network, rate_limited, insufficient_space,
        /// busy, onnx_runtime_unavailable, model_missing or cancelled.</summary>
        public string Kind { get; }

        /// <summary>The whole error object (reset_at_unix for rate_limited; needed / available for
        /// insufficient_space).</summary>
        public IReadOnlyDictionary<string, object?> Detail { get; }
    }

    internal static unsafe class Sss
    {
        public static Exception Error()
        {
            IntPtr p = SssNative.se_sss_last_error();
            if (p == IntPtr.Zero) return Interop.Fail(Interop.LastError());
            var d = (Dictionary<string, object?>)Json.Parse(Interop.FromUtf8Z(p))!;
            return new SemanticSearchException(d["message"] as string ?? "", d["kind"] as string ?? "", d);
        }

        public static object? Take(IntPtr p)
        {
            if (p == IntPtr.Zero) throw Error();
            return Wire.Take(p, exactIntegers: true);
        }

        public static Dictionary<string, object?> Map(object? v) => (Dictionary<string, object?>)v!;

        public delegate IntPtr Call(byte* p, UIntPtr len);

        public static object? WithBytes(byte[] bytes, Call call)
        {
            fixed (byte* p = bytes.Length == 0 ? new byte[1] : bytes) return Take(call(p, (UIntPtr)bytes.Length));
        }

        public static object? WithString(string s, Call call) => WithBytes(Interop.ToUtf8(s), call);

        public static object? WithRequest(object? request, Call call)
        {
            var w = new WireWriter();
            Write(w, request);
            return WithBytes(w.ToBytes(), call);
        }

        /// <summary>Writes plain values (dictionaries, lists, strings, numbers, bools, null).</summary>
        public static void Write(WireWriter w, object? v)
        {
            switch (v)
            {
                case null: w.Null(); break;
                case string s: w.String(s); break;
                case bool b: w.Bool(b); break;
                case int i: w.Long(i); break;
                case long l: w.Long(l); break;
                case ulong u: w.ULong(u); break;
                case float f: w.Double(f); break;
                case double d: w.Double(d); break;
                case IDictionary<string, object?> map:
                    w.BeginObject();
                    foreach (var kv in map) { w.Name(kv.Key); Write(w, kv.Value); }
                    w.End();
                    break;
                case System.Collections.IEnumerable list:
                    w.BeginArray();
                    foreach (var x in list) Write(w, x);
                    w.End();
                    break;
                default: throw new ArgumentException("unsupported request value " + v.GetType());
            }
        }

        public static long L(object? v) => v is long l ? l : v is ulong u ? (long)u : (long)(double)v!;
        public static double D(object? v) => v is double d ? d : v is long l ? l : Convert.ToDouble(v, CultureInfo.InvariantCulture);
    }

    /// <summary>Cancels the calls it is passed to, from any thread.</summary>
    public sealed class SemanticCancelToken : IDisposable
    {
        private readonly object _gate = new object();
        private IntPtr _handle = SssNative.se_sss_cancel_new();

        /// <summary>The native token for a call; throws once disposed. Dispose only after the
        /// calls it was passed to have returned.</summary>
        internal IntPtr Handle
        {
            get
            {
                lock (_gate)
                {
                    if (_handle == IntPtr.Zero) throw new ObjectDisposedException(nameof(SemanticCancelToken));
                    return _handle;
                }
            }
        }

        /// <summary>Cancels the calls this token was passed to; any thread; no-op once disposed.</summary>
        public void Cancel()
        {
            lock (_gate) { if (_handle != IntPtr.Zero) SssNative.se_sss_cancel(_handle); }
        }

        public void Dispose()
        {
            lock (_gate)
            {
                if (_handle == IntPtr.Zero) return;
                SssNative.se_sss_cancel_free(_handle);
                _handle = IntPtr.Zero;
            }
        }
    }

    /// <summary>One line a search found: the host reads its text by (BookId, LineIndex).</summary>
    public sealed class SemanticHit
    {
        internal SemanticHit(Dictionary<string, object?> j)
        {
            BookId = Sss.L(j["book_id"]); LineIndex = Sss.L(j["line_index"]);
            Window = (int)Sss.L(j["window"]); Score = Sss.D(j["score"]);
        }
        public long BookId { get; }
        public long LineIndex { get; }
        public int Window { get; }
        public double Score { get; }
    }

    /// <summary>A search's hits and how it ran.</summary>
    public sealed class SemanticResult
    {
        internal SemanticResult(Dictionary<string, object?> j)
        {
            var hits = new List<SemanticHit>();
            foreach (var h in (List<object?>)j["hits"]!) hits.Add(new SemanticHit(Sss.Map(h)));
            Hits = hits;
            Generation = Sss.L(j["generation"]);
            SemanticAvailable = (bool)j["semantic_available"]!;
            FallbackReason = j["fallback_reason"] as string;
            LatencyMs = Sss.L(j["latency_ms"]);
        }
        public IReadOnlyList<SemanticHit> Hits { get; }
        public long Generation { get; }
        public bool SemanticAvailable { get; }
        public string? FallbackReason { get; }
        public long LatencyMs { get; }
    }

    /// <summary>A span to mark, in UTF-16 units (string indices).</summary>
    public sealed class SemanticHighlight
    {
        internal SemanticHighlight(Dictionary<string, object?> j)
        {
            Start = (int)Sss.L(j["start"]); End = (int)Sss.L(j["end"]);
            Score = j.TryGetValue("score", out var s) && s != null ? Sss.D(s) : (double?)null;
        }
        public int Start { get; }
        public int End { get; }
        public double? Score { get; }

        internal static List<SemanticHighlight?> List(object? v)
        {
            var list = new List<SemanticHighlight?>();
            foreach (var h in (List<object?>)v!) list.Add(h == null ? null : new SemanticHighlight(Sss.Map(h)));
            return list;
        }
    }

    /// <summary>The highlights ready now, and the indexes still pending.</summary>
    public sealed class QuickHighlights
    {
        internal QuickHighlights(Dictionary<string, object?> j)
        {
            Highlights = SemanticHighlight.List(j["highlights"]);
            var pending = new List<int>();
            foreach (var i in (List<object?>)j["pending"]!) pending.Add((int)Sss.L(i));
            Pending = pending;
        }
        public IReadOnlyList<SemanticHighlight?> Highlights { get; }
        public IReadOnlyList<int> Pending { get; }
    }

    /// <summary>An update check's progress: State running / done / failed / cancelled, Phase
    /// index / download / install / finished.</summary>
    public sealed class SemanticUpdateProgress
    {
        internal SemanticUpdateProgress(Dictionary<string, object?> j)
        {
            State = (string)j["state"]!; Phase = (string)j["phase"]!;
            CurrentVersion = j["current_version"] == null ? (long?)null : Sss.L(j["current_version"]);
            LatestVersion = j["latest_version"] == null ? (long?)null : Sss.L(j["latest_version"]);
            PackagesTotal = Sss.L(j["packages_total"]); PackagesDone = Sss.L(j["packages_done"]);
            BytesTotal = Sss.L(j["bytes_total"]); BytesDone = Sss.L(j["bytes_done"]);
            Error = j["error"] as string;
        }
        public string State { get; }
        public string Phase { get; }
        public long? CurrentVersion { get; }
        public long? LatestVersion { get; }
        public long PackagesTotal { get; }
        public long PackagesDone { get; }
        public long BytesTotal { get; }
        public long BytesDone { get; }
        public string? Error { get; }
    }

    /// <summary>An update check on its own native thread (Engine::check_for_updates).</summary>
    public sealed unsafe class SemanticUpdate : IDisposable
    {
        private IntPtr _h;
        private SemanticUpdate(IntPtr h) { _h = h; }

        /// <summary>Starts a check of the host's library version against Otzaria's model catalogue
        /// and the vectors releases at <paramref name="apiBase"/>.</summary>
        public static SemanticUpdate Start(string vectorsDir, long libraryVersion, string catalogUrl, string apiBase,
            string? webBase = null, string? libraryTag = null, string? cachedReleases = null,
            IEnumerable<TimeSpan>? networkRetryDelays = null, TimeSpan? busyRetryDelay = null, bool failWhenBusy = false)
        {
            var r = new Dictionary<string, object?>
            {
                ["vectors_dir"] = vectorsDir, ["library_version"] = libraryVersion, ["library_tag"] = libraryTag,
                ["catalog_url"] = catalogUrl, ["api_base"] = apiBase, ["web_base"] = webBase, ["cached_releases"] = cachedReleases,
            };
            if (networkRetryDelays != null)
            {
                var ms = new List<object?>();
                foreach (var d in networkRetryDelays) ms.Add((long)d.TotalMilliseconds);
                r["network_retry_delays_ms"] = ms;
            }
            if (failWhenBusy) r["busy_retry_delay_ms"] = -1L;
            else if (busyRetryDelay != null) r["busy_retry_delay_ms"] = (long)busyRetryDelay.Value.TotalMilliseconds;
            var w = new WireWriter();
            Sss.Write(w, r);
            byte[] bytes = w.ToBytes();
            IntPtr h;
            fixed (byte* p = bytes) h = SssNative.se_sss_update_start(p, (UIntPtr)bytes.Length);
            if (h == IntPtr.Zero) throw Sss.Error();
            return new SemanticUpdate(h);
        }

        public SemanticUpdateProgress Progress => new SemanticUpdateProgress(Sss.Map(Sss.Take(SssNative.se_sss_update_progress(_h))));
        public void Cancel() => SssNative.se_sss_update_cancel(_h);

        /// <summary>Blocks until the check ends: its UpdateOutcome, once.</summary>
        public Dictionary<string, object?> Wait() => Sss.Map(Sss.Take(SssNative.se_sss_update_wait(_h)));

        /// <summary>Cancels a running check, waits for it, frees it.</summary>
        public void Dispose()
        {
            if (_h == IntPtr.Zero) return;
            SssNative.se_sss_update_free(_h);
            _h = IntPtr.Zero;
        }
    }

    /// <summary>SeforimSemanticSearch (Otzaria's semantic library): an installed set, opened.
    /// Calls block; complex results are the API's own objects as dictionaries.</summary>
    public sealed unsafe class SemanticEngine : IDisposable
    {
        private IntPtr _h;
        private SemanticEngine(IntPtr h) { _h = h; }

        /// <summary>The native engine for a call that takes it (hybrid search); throws once disposed.</summary>
        internal IntPtr Handle => _h != IntPtr.Zero ? _h : throw new ObjectDisposedException(nameof(SemanticEngine));

        private static IntPtr Tok(SemanticCancelToken? c) => c?.Handle ?? IntPtr.Zero;

        /// <summary>Opens the set installed in <paramref name="vectorsDir"/>; <paramref name="onnxRuntime"/>
        /// is the host's ONNX Runtime library (null: the engine's own lookup).</summary>
        public static SemanticEngine Open(string vectorsDir, string? onnxRuntime = null, int? scanThreads = null)
        {
            var w = new WireWriter();
            Sss.Write(w, new Dictionary<string, object?> { ["vectors_dir"] = vectorsDir, ["onnx_runtime"] = onnxRuntime, ["scan_threads"] = scanThreads });
            byte[] bytes = w.ToBytes();
            IntPtr h;
            fixed (byte* p = bytes) h = SssNative.se_sss_open(p, (UIntPtr)bytes.Length);
            if (h == IntPtr.Zero) throw Sss.Error();
            return new SemanticEngine(h);
        }

        /// <summary>What a directory holds without opening it (VectorsInfo), or null.</summary>
        public static Dictionary<string, object?>? VectorsInfo(string vectorsDir) =>
            Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_vectors_info(p, l)) as Dictionary<string, object?>;

        public static Dictionary<string, object?> Coverage(string vectorsDir, SemanticCancelToken? cancel = null) =>
            Sss.Map(Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_coverage(p, l, Tok(cancel))));

        public static Dictionary<string, object?> CoveredBooks(string vectorsDir, SemanticCancelToken? cancel = null) =>
            Sss.Map(Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_covered_books(p, l, Tok(cancel))));

        public static string? CoveredBooksStamp(string vectorsDir) =>
            Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_covered_books_stamp(p, l)) as string;

        /// <summary>The span of a window of a text in UTF-16 units, or null.</summary>
        public static (int Start, int End)? WindowSpan(string text, byte window)
        {
            var v = Sss.WithString(text, (p, l) => SssNative.se_sss_window_span(p, l, window));
            if (v == null) return null;
            var m = Sss.Map(v);
            return ((int)Sss.L(m["start"]), (int)Sss.L(m["end"]));
        }

        public long LibraryVersion
        {
            get
            {
                long v = SssNative.se_sss_library_version(_h);
                if (v < 0) throw Sss.Error();
                return v;
            }
        }

        public Dictionary<string, object?> Info => Sss.Map(Sss.Take(SssNative.se_sss_info(_h)));
        public Dictionary<string, object?> ModelInfo => Sss.Map(Sss.Take(SssNative.se_sss_model_info(_h)));
        public Dictionary<string, object?> Reload() => Sss.Map(Sss.Take(SssNative.se_sss_reload(_h)));

        public SemanticResult Search(string query, int k = 20, int offset = 0, IEnumerable<long>? books = null, SemanticCancelToken? cancel = null) =>
            new SemanticResult(Sss.Map(Sss.WithRequest(new Dictionary<string, object?>
            { ["query"] = query, ["k"] = k, ["offset"] = offset, ["books"] = books },
                (p, l) => SssNative.se_sss_search(_h, p, l, Tok(cancel)))));

        public SemanticResult Similar(long bookId, long lineIndex, int k = 20, IEnumerable<long>? books = null, SemanticCancelToken? cancel = null) =>
            new SemanticResult(Sss.Map(Sss.WithRequest(new Dictionary<string, object?>
            { ["book_id"] = bookId, ["line_index"] = lineIndex, ["k"] = k, ["books"] = books },
                (p, l) => SssNative.se_sss_similar(_h, p, l, Tok(cancel)))));

        /// <summary>Nearest lines to points: a NearestRequest (points, top_k, books, exclude, min_score,
        /// pool "Best" / "PerPoint", max_candidates, rescore); returns its NearestResponse.</summary>
        public Dictionary<string, object?> Nearest(IDictionary<string, object?> request, SemanticCancelToken? cancel = null) =>
            Sss.Map(Sss.WithRequest(request, (p, l) => SssNative.se_sss_nearest(_h, p, l, Tok(cancel))));

        public List<double[]> Embed(IReadOnlyList<string> texts, bool asPassage = false, SemanticCancelToken? cancel = null)
        {
            var v = (List<object?>)Sss.WithRequest(new Dictionary<string, object?> { ["texts"] = texts, ["as_passage"] = asPassage },
                (p, l) => SssNative.se_sss_embed(_h, p, l, Tok(cancel)))!;
            var result = new List<double[]>();
            foreach (var row in v)
            {
                var r = (List<object?>)row!;
                var a = new double[r.Count];
                for (int i = 0; i < a.Length; i++) a[i] = Sss.D(r[i]);
                result.Add(a);
            }
            return result;
        }

        /// <summary>Each text's length as a query in model tokens (QueryTokens).</summary>
        public Dictionary<string, object?> QueryTokens(IReadOnlyList<string> texts) =>
            Sss.Map(Sss.WithRequest(new Dictionary<string, object?> { ["texts"] = texts }, (p, l) => SssNative.se_sss_query_tokens(_h, p, l)));

        public List<SemanticHighlight?> Highlights(string query, IReadOnlyList<string> texts, SemanticCancelToken? cancel = null) =>
            SemanticHighlight.List(Sss.WithRequest(new Dictionary<string, object?> { ["query"] = query, ["texts"] = texts },
                (p, l) => SssNative.se_sss_highlights(_h, p, l, Tok(cancel))));

        public QuickHighlights HighlightsNow(string query, IReadOnlyList<string> texts) =>
            new QuickHighlights(Sss.Map(Sss.WithRequest(new Dictionary<string, object?> { ["query"] = query, ["texts"] = texts },
                (p, l) => SssNative.se_sss_highlights_now(_h, p, l))));

        /// <summary>Compacts when the policy (a CompactPolicy; null = defaults) says so (CompactResult).</summary>
        public Dictionary<string, object?> Compact(IDictionary<string, object?>? policy = null, SemanticCancelToken? cancel = null) =>
            Sss.Map(Sss.WithRequest(policy ?? new Dictionary<string, object?>(), (p, l) => SssNative.se_sss_compact(_h, p, l, Tok(cancel))));

        public Dictionary<string, object?> Verify(SemanticCancelToken? cancel = null) => Sss.Map(Sss.Take(SssNative.se_sss_verify(_h, Tok(cancel))));

        public Dictionary<string, object?> RetirePrevious(SemanticCancelToken? cancel = null) =>
            Sss.Map(Sss.Take(SssNative.se_sss_retire_previous(_h, Tok(cancel))));

        public void Dispose()
        {
            if (_h == IntPtr.Zero) return;
            SssNative.se_sss_close(_h);
            _h = IntPtr.Zero;
        }
    }
}
