using System;
using System.Collections.Generic;
using System.Globalization;
using System.Net.Http;
using System.Threading;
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
        public static long? OptL(object? v) => v == null ? (long?)null : L(v);
        public static object? Get(Dictionary<string, object?> j, string key) => j.TryGetValue(key, out var v) ? v : null;
        public static List<object?> List(object? v) => v as List<object?> ?? new List<object?>();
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

    /// <summary>A licence or notice file of the query model, as its authors wrote it.</summary>
    public sealed class SemanticLicenseText
    {
        internal SemanticLicenseText(Dictionary<string, object?> j) { File = (string)j["file"]!; Text = (string)j["text"]!; }
        public string File { get; }
        public string Text { get; }
    }

    /// <summary>What an open engine holds (the API's Info).</summary>
    public sealed class SemanticInfo
    {
        internal SemanticInfo(Dictionary<string, object?> j)
        {
            VectorsDir = (string)j["vectors_dir"]!; Generation = Sss.L(j["generation"]); LibraryVersion = Sss.L(j["library_version"]);
            LibraryReleaseTag = (string)j["library_release_tag"]!; SetBooks = Sss.L(j["set_books"]); Segments = Sss.L(j["segments"]);
            SlotsLive = Sss.L(j["slots_live"]); SlotsDead = Sss.L(j["slots_dead"]); BytesOnDisk = Sss.L(j["bytes_on_disk"]);
            NeedsCompaction = (bool)j["needs_compaction"]!; RecoveredFromPrevious = (bool)j["recovered_from_previous"]!;
            IdentityDigest = (string)j["identity_digest"]!; ModelFamily = (string)j["model_family"]!;
            EmbeddingDim = (int)Sss.L(j["embedding_dim"]); ModelLoaded = (bool)j["model_loaded"]!; EmbeddingBackend = Sss.Get(j, "embedding_backend") as string;
        }
        public string VectorsDir { get; }
        public long Generation { get; }
        public long LibraryVersion { get; }
        public string LibraryReleaseTag { get; }
        /// <summary>Books the key file of the open generation holds.</summary>
        public long SetBooks { get; }
        public long Segments { get; }
        public long SlotsLive { get; }
        public long SlotsDead { get; }
        public long BytesOnDisk { get; }
        public bool NeedsCompaction { get; }
        public bool RecoveredFromPrevious { get; }
        public string IdentityDigest { get; }
        /// <summary>The model family, as repository@revision.</summary>
        public string ModelFamily { get; }
        public int EmbeddingDim { get; }
        public bool ModelLoaded { get; }
        public string? EmbeddingBackend { get; }
    }

    /// <summary>The query model an engine opened, with its licence (the API's ModelInfo).</summary>
    public sealed class SemanticModelInfo
    {
        internal SemanticModelInfo(Dictionary<string, object?> j)
        {
            FamilyId = (string)j["family_id"]!; TokenizerChecksum = (string)j["tokenizer_checksum"]!; Checksum = (string)j["checksum"]!;
            Quantization = (string)j["quantization"]!; EmbeddingDim = (int)Sss.L(j["embedding_dim"]); Graph = (string)j["graph"]!;
            var license = new List<SemanticLicenseText>();
            foreach (var l in Sss.List(Sss.Get(j, "license"))) license.Add(new SemanticLicenseText(Sss.Map(l)));
            License = license;
        }
        public string FamilyId { get; }
        public string TokenizerChecksum { get; }
        /// <summary>The package checksum (otzaria-onnx-package-v1).</summary>
        public string Checksum { get; }
        /// <summary>int8 or fp32.</summary>
        public string Quantization { get; }
        public int EmbeddingDim { get; }
        /// <summary>The ONNX graph the engine runs.</summary>
        public string Graph { get; }
        public IReadOnlyList<SemanticLicenseText> License { get; }
    }

    /// <summary>What a set directory holds, read without opening it (the API's VectorsInfo).</summary>
    public sealed class SemanticVectorsInfo
    {
        internal SemanticVectorsInfo(Dictionary<string, object?> j)
        {
            Format = (string)j["format"]!; Generation = Sss.L(j["generation"]); LibraryVersion = Sss.L(j["library_version"]);
            LibraryReleaseTag = (string)j["library_release_tag"]!; Segments = Sss.L(j["segments"]); SlotsLive = Sss.L(j["slots_live"]);
            BytesOnDisk = Sss.L(j["bytes_on_disk"]); NeedsCompaction = (bool)j["needs_compaction"]!; ModelFamily = (string)j["model_family"]!;
            var models = new List<string>();
            foreach (var m in Sss.List(j["models_installed"])) models.Add((string)m!);
            ModelsInstalled = models;
        }
        /// <summary>"keyed": the set this engine opens; "oxv": Otzaria's earlier format, which it does not
        /// open (an update replaces it).</summary>
        public string Format { get; }
        public long Generation { get; }
        public long LibraryVersion { get; }
        public string LibraryReleaseTag { get; }
        public long Segments { get; }
        public long SlotsLive { get; }
        public long BytesOnDisk { get; }
        public bool NeedsCompaction { get; }
        public string ModelFamily { get; }
        /// <summary>The precisions of the installed models the set accepts; empty when it needs a model.</summary>
        public IReadOnlyList<string> ModelsInstalled { get; }
    }

    /// <summary>How much of the library a set covers (the API's Coverage).</summary>
    public sealed class SemanticCoverage
    {
        internal SemanticCoverage(Dictionary<string, object?> j)
        {
            LiveKeyedLines = Sss.L(j["live_keyed_lines"]); CoveredLines = Sss.L(j["covered_lines"]);
            BooksLive = Sss.L(j["books_live"]); BooksCovered = Sss.L(j["books_covered"]);
            VectorsLibraryVersion = Sss.L(j["vectors_library_version"]); Ratio = Sss.D(j["ratio"]);
        }
        /// <summary>Lines the recipe embeds.</summary>
        public long LiveKeyedLines { get; }
        public long CoveredLines { get; }
        public long BooksLive { get; }
        public long BooksCovered { get; }
        public long VectorsLibraryVersion { get; }
        /// <summary>CoveredLines / LiveKeyedLines, or 0.</summary>
        public double Ratio { get; }
    }

    /// <summary>The books a set covers, and the state of the set the answer is for.</summary>
    public sealed class SemanticCoveredBooks
    {
        internal SemanticCoveredBooks(Dictionary<string, object?> j)
        {
            var ids = new List<long>();
            foreach (var id in Sss.List(j["book_ids"])) ids.Add(Sss.L(id));
            BookIds = ids;
            SetKey = (string)j["set_key"]!; Generation = Sss.L(j["generation"]);
            VectorsLibraryVersion = Sss.L(j["vectors_library_version"]); RecoveredFromPrevious = (bool)j["recovered_from_previous"]!;
        }
        public IReadOnlyList<long> BookIds { get; }
        /// <summary>Compare for equality only.</summary>
        public string SetKey { get; }
        public long Generation { get; }
        public long VectorsLibraryVersion { get; }
        public bool RecoveredFromPrevious { get; }
    }

    /// <summary>A release an update installed (or a CheckOnly update would install).</summary>
    public sealed class SemanticPlannedRelease
    {
        internal SemanticPlannedRelease(Dictionary<string, object?> j)
        {
            ReleaseTag = (string)j["release_tag"]!; From = Sss.OptL(Sss.Get(j, "from")); To = Sss.L(j["to"]);
            Bytes = Sss.L(j["bytes"]); Retrain = Sss.Get(j, "retrain") as string;
        }
        public string ReleaseTag { get; }
        /// <summary>The library version a delta starts from; null for a base.</summary>
        public long? From { get; }
        public long To { get; }
        public long Bytes { get; }
        public string? Retrain { get; }
    }

    /// <summary>The query model an update left installed.</summary>
    public sealed class SemanticModelOutcome
    {
        internal SemanticModelOutcome(Dictionary<string, object?> j)
        {
            Label = (string)j["label"]!; FamilyId = (string)j["family_id"]!; Quantization = (string)j["quantization"]!;
            Checksum = (string)j["checksum"]!; Downloaded = (bool)j["downloaded"]!;
        }
        /// <summary>The catalogue's name for it, to show the user.</summary>
        public string Label { get; }
        public string FamilyId { get; }
        public string Quantization { get; }
        public string Checksum { get; }
        /// <summary>Downloaded by this update: an open engine opens again to use it.</summary>
        public bool Downloaded { get; }
    }

    /// <summary>What an update did (the API's UpdateOutcome).</summary>
    public sealed class SemanticUpdateOutcome
    {
        internal SemanticUpdateOutcome(Dictionary<string, object?> j)
        {
            Updated = (bool)j["updated"]!; From = Sss.OptL(Sss.Get(j, "from")); To = Sss.OptL(Sss.Get(j, "to"));
            var packages = new List<SemanticPlannedRelease>();
            foreach (var p in Sss.List(j["packages"])) packages.Add(new SemanticPlannedRelease(Sss.Map(p)));
            Packages = packages;
            DownloadedBytes = Sss.L(j["downloaded_bytes"]); UnpublishedVersion = Sss.OptL(Sss.Get(j, "unpublished_version"));
            var model = Sss.Get(j, "model");
            Model = model == null ? null : new SemanticModelOutcome(Sss.Map(model));
            var plan = Sss.Get(j, "plan");
            Plan = plan == null ? null : new SemanticUpdatePlan(Sss.Map(plan));
        }
        /// <summary>Whether a release was installed.</summary>
        public bool Updated { get; }
        public long? From { get; }
        public long? To { get; }
        public IReadOnlyList<SemanticPlannedRelease> Packages { get; }
        public long DownloadedBytes { get; }
        /// <summary>The host's version, when no vectors are published for it yet.</summary>
        public long? UnpublishedVersion { get; }
        public SemanticModelOutcome? Model { get; }
        /// <summary>A CheckOnly update's plan, when it would download anything; null when up to date or
        /// nothing is published for the host's version.</summary>
        public SemanticUpdatePlan? Plan { get; }
    }

    /// <summary>What a check-only update would download, for a consent step ("update available, N MB").</summary>
    public sealed class SemanticUpdatePlan
    {
        internal SemanticUpdatePlan(Dictionary<string, object?> j)
        {
            var releases = new List<SemanticPlannedRelease>();
            foreach (var r in Sss.List(j["releases"])) releases.Add(new SemanticPlannedRelease(Sss.Map(r)));
            Releases = releases;
            Bytes = Sss.L(j["bytes"]); ModelBytes = Sss.L(j["model_bytes"]); ModelLabel = (string)j["model_label"]!;
        }
        /// <summary>The releases the update would install, in order (a base, or a chain of deltas).</summary>
        public IReadOnlyList<SemanticPlannedRelease> Releases { get; }
        /// <summary>Bytes the update would download: the model's missing files and the releases'.</summary>
        public long Bytes { get; }
        /// <summary>Of those, the model's (0 when the model it needs is installed).</summary>
        public long ModelBytes { get; }
        /// <summary>The catalogue's name of the model the vectors need, to show the user.</summary>
        public string ModelLabel { get; }
    }

    /// <summary>A query model loaded and run with no vector set (SemanticEngine.ModelCheck).</summary>
    public sealed class SemanticModelCheck
    {
        internal SemanticModelCheck(Dictionary<string, object?> j)
        {
            FamilyId = (string)j["family_id"]!; Checksum = (string)j["checksum"]!; Quantization = (string)j["quantization"]!;
            TokenizerChecksum = (string)j["tokenizer_checksum"]!; EmbeddingDim = (int)Sss.L(j["embedding_dim"]); Graph = (string)j["graph"]!;
            Backend = Sss.Get(j, "backend") as string; Norm = Sss.D(j["norm"]); LoadMs = Sss.L(j["load_ms"]); EmbedMs = Sss.L(j["embed_ms"]);
        }
        public string FamilyId { get; }
        public string Checksum { get; }
        public string Quantization { get; }
        public string TokenizerChecksum { get; }
        public int EmbeddingDim { get; }
        public string Graph { get; }
        /// <summary>The embedding backend that ran ("onnx" in a release build).</summary>
        public string? Backend { get; }
        /// <summary>The query vector's norm: 1 for a good vector.</summary>
        public double Norm { get; }
        public long LoadMs { get; }
        public long EmbedMs { get; }
    }

    /// <summary>A request an update asks the host to send (SemanticUpdateRequest.HostHttp).</summary>
    public sealed class SemanticHttpRequest
    {
        internal SemanticHttpRequest(Dictionary<string, object?> j)
        {
            Id = Sss.L(j["id"]); Method = (string)j["method"]!; Url = (string)j["url"]!;
            var headers = new List<KeyValuePair<string, string>>();
            foreach (var h in Sss.List(j["headers"])) { var pair = (List<object?>)h!; headers.Add(new KeyValuePair<string, string>((string)pair[0]!, (string)pair[1]!)); }
            Headers = headers;
            FollowRedirects = (bool)j["follow_redirects"]!;
            var ms = Sss.OptL(Sss.Get(j, "timeout_ms"));
            Timeout = ms == null ? (TimeSpan?)null : TimeSpan.FromMilliseconds(ms.Value);
        }
        public long Id { get; }
        /// <summary>GET or HEAD.</summary>
        public string Method { get; }
        public string Url { get; }
        public IReadOnlyList<KeyValuePair<string, string>> Headers { get; }
        public bool FollowRedirects { get; }
        /// <summary>The whole call's ceiling; null for a download (it runs as long as bytes come).</summary>
        public TimeSpan? Timeout { get; }
    }

    /// <summary>What the update did with body bytes the host sent.</summary>
    public enum SemanticBodyResult
    {
        /// <summary>Taken.</summary>
        Taken,
        /// <summary>The update no longer wants this response: stop sending it.</summary>
        Gone,
        /// <summary>The update's buffer stayed full for the wait: send the same bytes again.</summary>
        Full,
    }

    /// <summary>What an update fetches and from where: Otzaria's model catalogue and the vectors releases
    /// of the host's library version.</summary>
    public sealed class SemanticUpdateRequest
    {
        public SemanticUpdateRequest(string vectorsDir, long libraryVersion, string catalogUrl, string apiBase)
        {
            VectorsDir = vectorsDir; LibraryVersion = libraryVersion; CatalogUrl = catalogUrl; ApiBase = apiBase;
        }
        public string VectorsDir { get; set; }
        public long LibraryVersion { get; set; }
        public string CatalogUrl { get; set; }
        /// <summary>https://api.github.com/repos/owner/repo of the vectors releases.</summary>
        public string ApiBase { get; set; }
        /// <summary>https://github.com/owner/repo; null skips the page probe.</summary>
        public string? WebBase { get; set; }
        /// <summary>The library's release tag (v&lt;N&gt;-&lt;timestamp&gt;), when known; saves listing releases.</summary>
        public string? LibraryTag { get; set; }
        /// <summary>A cached list of the repository's releases (GitHub's JSON, newest first).</summary>
        public string? CachedReleases { get; set; }
        /// <summary>Waits before each retry of a cut download; null = the defaults; empty = no retry.</summary>
        public IEnumerable<TimeSpan>? NetworkRetryDelays { get; set; }
        /// <summary>While another install holds the set, check again after this; null = the default.</summary>
        public TimeSpan? BusyRetryDelay { get; set; }
        /// <summary>Fail with kind busy instead of waiting for another install.</summary>
        public bool FailWhenBusy { get; set; }
        /// <summary>The host sends every request (SemanticUpdate.ServeHttp, or NextHttpRequest and the rest):
        /// its own HTTP stack, proxy, system certificates (a filtering proxy's root).</summary>
        public bool HostHttp { get; set; }
        /// <summary>With HostHttp: the host answers from a local source (a mirror): no page probe, no
        /// timeouts, no retries.</summary>
        public bool LocalSource { get; set; }
        /// <summary>Stop before the first download: Wait's outcome has the Plan (releases, bytes), for the
        /// host to ask the user first. Nothing is downloaded or installed.</summary>
        public bool CheckOnly { get; set; }
        /// <summary>Install from a mirror folder the user has (a drive, a folder filled on another
        /// computer): Otzaria's update mirror, otzaria-mirror-api.json at its root; never the network.
        /// Not with HostHttp.</summary>
        public string? MirrorDir { get; set; }

        internal Dictionary<string, object?> ToWire()
        {
            var r = new Dictionary<string, object?>
            {
                ["vectors_dir"] = VectorsDir, ["library_version"] = LibraryVersion, ["library_tag"] = LibraryTag,
                ["catalog_url"] = CatalogUrl, ["api_base"] = ApiBase, ["web_base"] = WebBase, ["cached_releases"] = CachedReleases,
                ["host_http"] = HostHttp, ["local_source"] = LocalSource, ["check_only"] = CheckOnly, ["mirror_dir"] = MirrorDir,
            };
            if (NetworkRetryDelays != null)
            {
                var ms = new List<object?>();
                foreach (var d in NetworkRetryDelays) ms.Add((long)d.TotalMilliseconds);
                r["network_retry_delays_ms"] = ms;
            }
            if (FailWhenBusy) r["busy_retry_delay_ms"] = -1L;
            else if (BusyRetryDelay != null) r["busy_retry_delay_ms"] = (long)BusyRetryDelay.Value.TotalMilliseconds;
            return r;
        }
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

    /// <summary>An update on its own native thread (Engine::check_for_updates): poll Progress, Cancel,
    /// then Wait. With HostHttp, ServeHttp sends its requests first.</summary>
    public sealed unsafe class SemanticUpdate : IDisposable
    {
        private IntPtr _h;
        private SemanticUpdate(IntPtr h) { _h = h; }

        /// <summary>Starts an update.</summary>
        public static SemanticUpdate Start(SemanticUpdateRequest request)
        {
            var w = new WireWriter();
            Sss.Write(w, request.ToWire());
            byte[] bytes = w.ToBytes();
            IntPtr h;
            fixed (byte* p = bytes) h = SssNative.se_sss_update_start(p, (UIntPtr)bytes.Length);
            if (h == IntPtr.Zero) throw Sss.Error();
            return new SemanticUpdate(h);
        }

        /// <summary>Starts an update of the host's library version against Otzaria's model catalogue
        /// and the vectors releases at <paramref name="apiBase"/>.</summary>
        public static SemanticUpdate Start(string vectorsDir, long libraryVersion, string catalogUrl, string apiBase,
            string? webBase = null, string? libraryTag = null, string? cachedReleases = null,
            IEnumerable<TimeSpan>? networkRetryDelays = null, TimeSpan? busyRetryDelay = null, bool failWhenBusy = false) =>
            Start(new SemanticUpdateRequest(vectorsDir, libraryVersion, catalogUrl, apiBase)
            {
                WebBase = webBase, LibraryTag = libraryTag, CachedReleases = cachedReleases,
                NetworkRetryDelays = networkRetryDelays, BusyRetryDelay = busyRetryDelay, FailWhenBusy = failWhenBusy,
            });

        public SemanticUpdateProgress Progress => new SemanticUpdateProgress(Sss.Map(Sss.Take(SssNative.se_sss_update_progress(_h))));
        public void Cancel() => SssNative.se_sss_update_cancel(_h);

        /// <summary>Blocks until the update ends: its outcome (with CheckOnly, its Plan), once.</summary>
        public SemanticUpdateOutcome Wait() => new SemanticUpdateOutcome(Sss.Map(Sss.Take(SssNative.se_sss_update_wait(_h))));

        /// <summary>The next request the update needs sent (HostHttp), waiting up to <paramref name="wait"/>;
        /// null when none came.</summary>
        public SemanticHttpRequest? NextHttpRequest(TimeSpan wait)
        {
            var v = Sss.Take(SssNative.se_sss_http_next(_h, (uint)Math.Max(0, Math.Min(uint.MaxValue, wait.TotalMilliseconds))));
            return v == null ? null : new SemanticHttpRequest(Sss.Map(v));
        }

        /// <summary>The response to request <paramref name="id"/>: its status and headers. False: the update
        /// no longer wants it (send nothing more).</summary>
        public bool RespondHttp(long id, int status, IEnumerable<KeyValuePair<string, string>> headers)
        {
            var list = new List<object?>();
            foreach (var h in headers) list.Add(new List<object?> { h.Key, h.Value });
            var w = new WireWriter();
            Sss.Write(w, list);
            byte[] bytes = w.ToBytes();
            int code;
            fixed (byte* p = bytes) code = SssNative.se_sss_http_head(_h, (ulong)id, (ushort)status, p, (UIntPtr)bytes.Length);
            if (code < 0) throw Sss.Error();
            return code == 0;
        }

        /// <summary>The next bytes of request <paramref name="id"/>'s body, in order; waits up to
        /// <paramref name="wait"/> while the update's buffer is full.</summary>
        public SemanticBodyResult SendHttpBody(long id, byte[] buffer, int offset, int count, TimeSpan wait)
        {
            if (offset < 0 || count < 0 || offset + count > buffer.Length) throw new ArgumentOutOfRangeException(nameof(count));
            int code;
            fixed (byte* p = buffer.Length == 0 ? new byte[1] : buffer)
                code = SssNative.se_sss_http_body(_h, (ulong)id, p + offset, (UIntPtr)count, (uint)Math.Max(0, Math.Min(uint.MaxValue, wait.TotalMilliseconds)));
            if (code < 0) throw Sss.Error();
            return code == 0 ? SemanticBodyResult.Taken : code == 1 ? SemanticBodyResult.Gone : SemanticBodyResult.Full;
        }

        /// <summary>Ends request <paramref name="id"/>: <paramref name="error"/> null when the body is
        /// complete, else why the call failed (before the response or within the body).</summary>
        public bool EndHttp(long id, string? error = null)
        {
            byte[] bytes = error == null ? Array.Empty<byte>() : Interop.ToUtf8(error);
            int code;
            fixed (byte* p = bytes.Length == 0 ? new byte[1] : bytes) code = SssNative.se_sss_http_end(_h, (ulong)id, p, (UIntPtr)bytes.Length);
            if (code < 0) throw Sss.Error();
            return code == 0;
        }

        /// <summary>Sends the update's requests through <paramref name="http"/> (the host's own stack: its
        /// proxy, certificates, a mirror's handler) until the update ends; then call Wait.
        /// Blocks; <paramref name="cancellationToken"/> cancels the update. The client should follow
        /// redirects; its Timeout bounds each response's head.</summary>
        public void ServeHttp(HttpClient http, CancellationToken cancellationToken = default)
        {
            using var registration = cancellationToken.Register(Cancel);
            var buffer = new byte[64 * 1024];
            while (true)
            {
                var request = NextHttpRequest(TimeSpan.FromMilliseconds(50));
                if (request == null)
                {
                    if (Progress.State != "running") return;
                    continue;
                }
                Send(http, request, buffer, cancellationToken);
            }
        }

        /// <summary>How long a body may stall before the host gives up on it.</summary>
        private static readonly TimeSpan BodyStall = TimeSpan.FromSeconds(60);

        private void Send(HttpClient http, SemanticHttpRequest request, byte[] buffer, CancellationToken cancellationToken)
        {
            try
            {
                using var message = new HttpRequestMessage(request.Method == "HEAD" ? HttpMethod.Head : HttpMethod.Get, request.Url);
                foreach (var h in request.Headers) message.Headers.TryAddWithoutValidation(h.Key, h.Value);
                using var call = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
                if (request.Timeout != null) call.CancelAfter(request.Timeout.Value);
                using var response = http.SendAsync(message, HttpCompletionOption.ResponseHeadersRead, call.Token).GetAwaiter().GetResult();
                var headers = new List<KeyValuePair<string, string>>();
                foreach (var h in response.Headers) headers.Add(new KeyValuePair<string, string>(h.Key, string.Join(", ", h.Value)));
                foreach (var h in response.Content.Headers) headers.Add(new KeyValuePair<string, string>(h.Key, string.Join(", ", h.Value)));
                if (!RespondHttp(request.Id, (int)response.StatusCode, headers)) return;
                if (request.Method != "HEAD")
                {
                    using var body = response.Content.ReadAsStreamAsync().GetAwaiter().GetResult();
                    while (true)
                    {
                        int n;
                        using (var stall = CancellationTokenSource.CreateLinkedTokenSource(call.Token))
                        {
                            stall.CancelAfter(BodyStall);
                            n = body.ReadAsync(buffer, 0, buffer.Length, stall.Token).GetAwaiter().GetResult();
                        }
                        if (n == 0) break;
                        SemanticBodyResult sent;
                        while ((sent = SendHttpBody(request.Id, buffer, 0, n, TimeSpan.FromSeconds(1))) == SemanticBodyResult.Full) { }
                        if (sent == SemanticBodyResult.Gone) return;
                    }
                }
                EndHttp(request.Id);
            }
            catch (Exception e) when (!(e is SemanticSearchException))
            {
                EndHttp(request.Id, e.GetType().Name + ": " + e.Message);
            }
        }

        /// <summary>Cancels a running update, waits for it, frees it. Not while ServeHttp runs.</summary>
        public void Dispose()
        {
            if (_h == IntPtr.Zero) return;
            SssNative.se_sss_update_free(_h);
            _h = IntPtr.Zero;
        }
    }

    /// <summary>SeforimSemanticSearch (Otzaria's semantic library): an installed set, opened.
    /// Calls block; results are typed (the rarer maintenance results stay the API's objects as
    /// dictionaries).</summary>
    public sealed unsafe class SemanticEngine : IDisposable
    {
        private readonly SssEngineHandle _safe;
        private SemanticEngine(SssEngineHandle h) { _safe = h; }

        /// <summary>Runs <paramref name="call"/> with the native engine, held so that a Dispose on another
        /// thread frees it only once the call returns; throws once disposed.</summary>
        internal T Use<T>(Func<IntPtr, T> call)
        {
            bool added = false;
            try
            {
                _safe.DangerousAddRef(ref added);
                return call(_safe.DangerousGetHandle());
            }
            finally
            {
                if (added) _safe.DangerousRelease();
            }
        }

        private static IntPtr Tok(SemanticCancelToken? c) => c?.Handle ?? IntPtr.Zero;

        /// <summary>Opens the set installed in <paramref name="vectorsDir"/>; <paramref name="onnxRuntime"/>
        /// is the host's ONNX Runtime library (null: the engine's own lookup).</summary>
        public static SemanticEngine Open(string vectorsDir, string? onnxRuntime = null, int? scanThreads = null)
        {
            var w = new WireWriter();
            Sss.Write(w, new Dictionary<string, object?> { ["vectors_dir"] = vectorsDir, ["onnx_runtime"] = onnxRuntime, ["scan_threads"] = scanThreads });
            byte[] bytes = w.ToBytes();
            SssEngineHandle h;
            fixed (byte* p = bytes) h = SssNative.se_sss_open(p, (UIntPtr)bytes.Length);
            if (h.IsInvalid) throw Sss.Error();
            return new SemanticEngine(h);
        }

        /// <summary>What a directory holds without opening it, or null when nothing is installed. Otzaria's
        /// earlier format reads as Format "oxv" (not as damage); a damaged set throws.</summary>
        public static SemanticVectorsInfo? VectorsInfo(string vectorsDir) =>
            Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_vectors_info(p, l)) is Dictionary<string, object?> d ? new SemanticVectorsInfo(d) : null;

        /// <summary>The format of what a directory holds: "keyed" (the set this engine opens), "oxv"
        /// (Otzaria's earlier format), "unknown" (damaged or newer), or null when nothing is installed.</summary>
        public static string? VectorsFormat(string vectorsDir) =>
            Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_vectors_format(p, l)) as string;

        public static SemanticCoverage Coverage(string vectorsDir, SemanticCancelToken? cancel = null) =>
            new SemanticCoverage(Sss.Map(Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_coverage(p, l, Tok(cancel)))));

        public static SemanticCoveredBooks CoveredBooks(string vectorsDir, SemanticCancelToken? cancel = null) =>
            new SemanticCoveredBooks(Sss.Map(Sss.WithString(vectorsDir, (p, l) => SssNative.se_sss_covered_books(p, l, Tok(cancel)))));

        /// <summary>Loads a query model with no vector set and embeds <paramref name="text"/> as a query, as a
        /// search would: proves <paramref name="onnxRuntime"/> (the host's ONNX Runtime library) against the
        /// model. <paramref name="modelDir"/> holds the model's files and model.json (a catalogue download or
        /// an installed models/&lt;checksum&gt;); <paramref name="graph"/> names the .onnx file when there are
        /// several. ONNX Runtime stays loaded in the process.</summary>
        public static SemanticModelCheck ModelCheck(string modelDir, string? onnxRuntime = null, string? graph = null,
            string? text = null, SemanticCancelToken? cancel = null) =>
            new SemanticModelCheck(Sss.Map(Sss.WithRequest(new Dictionary<string, object?>
            { ["model_dir"] = modelDir, ["onnx_runtime"] = onnxRuntime, ["graph"] = graph, ["text"] = text },
                (p, l) => SssNative.se_sss_model_check(p, l, Tok(cancel)))));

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

        /// <summary>What to show for hits: for each line the text of the window its hit was found in, with the
        /// footnotes in their places, no tags, points and accents kept; null for a window the line does not
        /// have (a line too short to be embedded has none). Row: the stored line.content, decoded; Notes: its
        /// line_note rows in noteIndex order (their LineIndex is not read), or null.</summary>
        public static List<string?> WindowPassages(IReadOnlyList<(string Row, IReadOnlyList<HybridBookNote>? Notes, byte Window)> lines)
        {
            var request = new List<object?>(lines.Count);
            foreach (var line in lines)
            {
                var notes = new List<object?>();
                foreach (var n in line.Notes ?? Array.Empty<HybridBookNote>())
                    notes.Add(new Dictionary<string, object?>
                    { ["char_pos"] = n.CharPos, ["has_marker"] = n.HasMarker, ["body"] = n.Body });
                request.Add(new Dictionary<string, object?>
                { ["row"] = line.Row ?? "", ["notes"] = notes, ["window"] = (long)line.Window });
            }
            var result = new List<string?>(lines.Count);
            foreach (var v in Sss.List(Sss.WithRequest(request, (p, l) => SssNative.se_sss_window_passages(p, l)))) result.Add(v as string);
            return result;
        }

        public long LibraryVersion
        {
            get
            {
                long v = Use(_h => SssNative.se_sss_library_version(_h));
                if (v < 0) throw Sss.Error();
                return v;
            }
        }

        public SemanticInfo Info => Use(_h => new SemanticInfo(Sss.Map(Sss.Take(SssNative.se_sss_info(_h)))));
        public SemanticModelInfo ModelInfo => Use(_h => new SemanticModelInfo(Sss.Map(Sss.Take(SssNative.se_sss_model_info(_h)))));
        public Dictionary<string, object?> Reload() => Use(_h => Sss.Map(Sss.Take(SssNative.se_sss_reload(_h))));

        public SemanticResult Search(string query, int k = 20, int offset = 0, IEnumerable<long>? books = null, SemanticCancelToken? cancel = null) =>
            Use(_h => new SemanticResult(Sss.Map(Sss.WithRequest(new Dictionary<string, object?>
            { ["query"] = query, ["k"] = k, ["offset"] = offset, ["books"] = books },
                (p, l) => SssNative.se_sss_search(_h, p, l, Tok(cancel))))));

        public SemanticResult Similar(long bookId, long lineIndex, int k = 20, IEnumerable<long>? books = null, SemanticCancelToken? cancel = null) =>
            Use(_h => new SemanticResult(Sss.Map(Sss.WithRequest(new Dictionary<string, object?>
            { ["book_id"] = bookId, ["line_index"] = lineIndex, ["k"] = k, ["books"] = books },
                (p, l) => SssNative.se_sss_similar(_h, p, l, Tok(cancel))))));

        /// <summary>Nearest lines to points: a NearestRequest (points, top_k, books, exclude, min_score,
        /// pool "Best" / "PerPoint", max_candidates, rescore); returns its NearestResponse.</summary>
        public Dictionary<string, object?> Nearest(IDictionary<string, object?> request, SemanticCancelToken? cancel = null) =>
            Use(_h => Sss.Map(Sss.WithRequest(request, (p, l) => SssNative.se_sss_nearest(_h, p, l, Tok(cancel)))));

        public List<double[]> Embed(IReadOnlyList<string> texts, bool asPassage = false, SemanticCancelToken? cancel = null)
        {
            var v = (List<object?>)Use(_h => Sss.WithRequest(new Dictionary<string, object?> { ["texts"] = texts, ["as_passage"] = asPassage },
                (p, l) => SssNative.se_sss_embed(_h, p, l, Tok(cancel))))!;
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
            Use(_h => Sss.Map(Sss.WithRequest(new Dictionary<string, object?> { ["texts"] = texts }, (p, l) => SssNative.se_sss_query_tokens(_h, p, l))));

        /// <summary>Where the set's <paramref name="lines"/> of book <paramref name="bookId"/> are in the host's
        /// library as it is now (at another version than the set): one current line index per line, null when its
        /// text is gone. <paramref name="rows"/>: the book's line.content, decoded, in (lineIndex, id) order;
        /// <paramref name="notes"/>: its line_note rows as {line_index, char_pos, has_marker, body}. The whole book
        /// is read: only while the set is behind the library.</summary>
        public List<long?> Relocate(long bookId, IReadOnlyList<long> lines, IReadOnlyList<string> rows,
            IReadOnlyList<Dictionary<string, object?>>? notes = null) =>
            Use(_h =>
            {
                var result = new List<long?>();
                foreach (var v in Sss.List(Sss.WithRequest(new Dictionary<string, object?>
                {
                    ["book_id"] = bookId, ["lines"] = lines, ["rows"] = rows,
                    ["notes"] = notes ?? (IReadOnlyList<Dictionary<string, object?>>)Array.Empty<Dictionary<string, object?>>(),
                }, (p, l) => SssNative.se_sss_relocate(_h, p, l))))
                    result.Add(v == null ? null : Sss.L(v));
                return result;
            });

        public List<SemanticHighlight?> Highlights(string query, IReadOnlyList<string> texts, SemanticCancelToken? cancel = null) =>
            Use(_h => SemanticHighlight.List(Sss.WithRequest(new Dictionary<string, object?> { ["query"] = query, ["texts"] = texts },
                (p, l) => SssNative.se_sss_highlights(_h, p, l, Tok(cancel)))));

        public QuickHighlights HighlightsNow(string query, IReadOnlyList<string> texts) =>
            Use(_h => new QuickHighlights(Sss.Map(Sss.WithRequest(new Dictionary<string, object?> { ["query"] = query, ["texts"] = texts },
                (p, l) => SssNative.se_sss_highlights_now(_h, p, l)))));

        /// <summary>Compacts when the policy (a CompactPolicy; null = defaults) says so (CompactResult).</summary>
        public Dictionary<string, object?> Compact(IDictionary<string, object?>? policy = null, SemanticCancelToken? cancel = null) =>
            Use(_h => Sss.Map(Sss.WithRequest(policy ?? new Dictionary<string, object?>(), (p, l) => SssNative.se_sss_compact(_h, p, l, Tok(cancel)))));

        public Dictionary<string, object?> Verify(SemanticCancelToken? cancel = null) => Use(_h => Sss.Map(Sss.Take(SssNative.se_sss_verify(_h, Tok(cancel)))));

        public Dictionary<string, object?> RetirePrevious(SemanticCancelToken? cancel = null) =>
            Use(_h => Sss.Map(Sss.Take(SssNative.se_sss_retire_previous(_h, Tok(cancel)))));

        public void Dispose() => _safe.Dispose();
    }
}
