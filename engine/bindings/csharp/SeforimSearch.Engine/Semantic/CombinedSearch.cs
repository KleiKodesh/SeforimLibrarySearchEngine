using System;
using System.Collections.Generic;
using System.Threading;
using SeforimSearch.Engine.Native;

namespace SeforimSearch.Engine.Semantic
{
    /// <summary>How a combined search fuses its two sides.</summary>
    public enum CombinedFusionMode
    {
        /// <summary>Weighted reciprocal-rank fusion: weight / (RrfK + rank) per side.</summary>
        Rrf,
        /// <summary>Weighted sum of each side's score, min-max normalised over its own candidates.</summary>
        Blend,
    }

    /// <summary>The fusion options of a combined search (defaults: RRF, k 60, weights 1).</summary>
    public sealed class CombinedFusion
    {
        public CombinedFusionMode Mode { get; set; } = CombinedFusionMode.Rrf;
        public double RrfK { get; set; } = 60;
        public double FullTextWeight { get; set; } = 1;
        public double SemanticWeight { get; set; } = 1;

        internal Dictionary<string, object?> ToMap() => new Dictionary<string, object?>
        {
            ["mode"] = Mode == CombinedFusionMode.Blend ? "blend" : "rrf",
            ["rrf_k"] = RrfK,
            ["fulltext_weight"] = FullTextWeight,
            ["semantic_weight"] = SemanticWeight,
        };
    }

    /// <summary>One line of a combined search, with what each side said about it.</summary>
    public sealed class CombinedHit
    {
        internal CombinedHit(Dictionary<string, object?> j)
        {
            BookId = Sss.L(j["book_id"]);
            LineIndex = OptL(j["line_index"]);
            LineId = OptL(j["line_id"]);
            Position = OptL(j["position"]);
            string found = j["found_by"] as string ?? "";
            FoundByFullText = found != "semantic";
            FoundBySemantic = found != "fulltext";
            Score = Sss.D(j["score"]);
            FullTextRank = (int?)OptL(j["fulltext_rank"]);
            FullTextScore = OptD(j["fulltext_score"]);
            SemanticRank = (int?)OptL(j["semantic_rank"]);
            SemanticScore = OptD(j["semantic_score"]);
            SemanticWindow = (int?)OptL(j["semantic_window"]);
        }

        private static long? OptL(object? v) => v == null ? null : Sss.L(v);
        private static double? OptD(object? v) => v == null ? null : Sss.D(v);

        public long BookId { get; }
        /// <summary>The line's index in its book; null for a full-text line the host did not map.</summary>
        public long? LineIndex { get; }
        /// <summary>The full-text side's line id; null when only the semantic side found the line.</summary>
        public long? LineId { get; }
        public long? Position { get; }
        public bool FoundByFullText { get; }
        public bool FoundBySemantic { get; }
        /// <summary>The fused score the list is ordered by.</summary>
        public double Score { get; }
        public int? FullTextRank { get; }
        /// <summary>Null when the full-text side ran without relevance scores.</summary>
        public double? FullTextScore { get; }
        public int? SemanticRank { get; }
        public double? SemanticScore { get; }
        public int? SemanticWindow { get; }
    }

    /// <summary>A page of a combined search and how the search ran.</summary>
    public sealed class CombinedPage
    {
        internal CombinedPage(Dictionary<string, object?> j)
        {
            var hits = new List<CombinedHit>();
            foreach (var h in (List<object?>)j["hits"]!) hits.Add(new CombinedHit(Sss.Map(h)));
            Hits = hits;
            Total = Sss.L(j["total"]);
            FullTextTotal = Sss.L(j["fulltext_total"]);
            FullTextCandidates = Sss.L(j["fulltext_candidates"]);
            SemanticCandidates = Sss.L(j["semantic_candidates"]);
            FullTextRelevance = j["fulltext_relevance"] is true;
            SemanticAvailable = j["semantic_available"] is true;
            FallbackReason = j["fallback_reason"] as string;
            Generation = Sss.L(j["generation"]);
            UnmappedLines = Sss.L(j["unmapped_lines"]);
        }

        public IReadOnlyList<CombinedHit> Hits { get; }
        /// <summary>Lines in the fused list.</summary>
        public long Total { get; }
        /// <summary>Every full-text hit (the candidates are the best of them).</summary>
        public long FullTextTotal { get; }
        public long FullTextCandidates { get; }
        public long SemanticCandidates { get; }
        /// <summary>False when the full-text side could not rank by relevance (catalog order, no scores).</summary>
        public bool FullTextRelevance { get; }
        public bool SemanticAvailable { get; }
        public string? FallbackReason { get; }
        public long Generation { get; }
        public long UnmappedLines { get; }
    }

    /// <summary>One query through the full-text engine and SeforimSemanticSearch, one list ranked by
    /// both (se_sss_combined_*). After <see cref="Run"/>, map the full-text lines the host's database
    /// knows (<see cref="NeedLines"/>, then <see cref="AddLines"/> with each line's index in its book),
    /// then read pages. Not thread-safe; dispose when done.</summary>
    public sealed unsafe class CombinedSearch : IDisposable
    {
        private IntPtr _h;
        private CombinedSearch(IntPtr h) { _h = h; }

        private IntPtr H => _h != IntPtr.Zero ? _h : throw new ObjectDisposedException(nameof(CombinedSearch));

        /// <summary>Runs both searches. <paramref name="fullText"/> is the full-text search (ranked by
        /// relevance whatever its order); <paramref name="query"/> the semantic side's text;
        /// <paramref name="books"/> filters both (or set <see cref="SearchOptions.Books"/>; both set:
        /// equal). Cancelling <paramref name="ct"/> stops either side (kind cancelled).</summary>
        public static CombinedSearch Run(SeforimIndex index, SearchOptions fullText, SemanticEngine engine, string query,
            IEnumerable<long>? books = null, int fullTextPool = 200, int semanticPool = 200,
            CombinedFusion? fusion = null, CancellationToken ct = default)
        {
            var request = new Dictionary<string, object?>
            {
                ["query"] = query,
                ["fulltext_pool"] = fullTextPool,
                ["semantic_pool"] = semanticPool,
                ["fusion"] = (fusion ?? new CombinedFusion()).ToMap(),
            };
            if (books != null) request["books"] = new List<long>(books);
            var w = new WireWriter();
            Sss.Write(w, request);
            byte[] req = w.ToBytes();
            byte[] ft = fullText.ToWire();
            IntPtr eng = engine.Handle;

            CancelTokenHandle? ftToken = null;
            SemanticCancelToken? semToken = null;
            CancellationTokenRegistration registration = default;
            try
            {
                if (ct.CanBeCanceled)
                {
                    ct.ThrowIfCancellationRequested();
                    ftToken = NativeMethods.se_cancel_token_new();
                    semToken = new SemanticCancelToken();
                    var both = (ftToken, semToken);
                    registration = ct.Register(s =>
                    {
                        var (f, m) = ((CancelTokenHandle, SemanticCancelToken))s!;
                        NativeMethods.se_cancel_token_cancel(f.DangerousGetHandle());
                        m.Cancel();
                    }, both);
                }
                IntPtr h;
                fixed (byte* f = ft.Length == 0 ? new byte[1] : ft)
                fixed (byte* r = req.Length == 0 ? new byte[1] : req)
                    h = SssNative.se_sss_combined_search(index.Handle, f, (UIntPtr)ft.Length, eng, r, (UIntPtr)req.Length,
                        ftToken?.DangerousGetHandle() ?? IntPtr.Zero, semToken?.Handle ?? IntPtr.Zero);
                if (h == IntPtr.Zero) throw Sss.Error();
                return new CombinedSearch(h);
            }
            finally
            {
                registration.Dispose();
                semToken?.Dispose();
                ftToken?.Dispose();
            }
        }

        /// <summary>The full-text candidates' line ids not mapped yet, best first.</summary>
        public IReadOnlyList<long> NeedLines()
        {
            var ids = new List<long>();
            foreach (var id in (List<object?>)Sss.Take(SssNative.se_sss_combined_need_lines(H))!) ids.Add(Sss.L(id));
            return ids;
        }

        /// <summary>Each full-text line's index in its book, from the host's database.</summary>
        public void AddLines(IEnumerable<(long LineId, long LineIndex)> lines)
        {
            var list = new List<object?>();
            foreach (var (id, index) in lines) list.Add(new List<object?> { id, index });
            var w = new WireWriter();
            Sss.Write(w, new Dictionary<string, object?> { ["lines"] = list });
            byte[] req = w.ToBytes();
            fixed (byte* r = req.Length == 0 ? new byte[1] : req)
                if (SssNative.se_sss_combined_add_lines(H, r, (UIntPtr)req.Length) != 0) throw Sss.Error();
        }

        /// <summary>Hits [offset, offset + count) of the fused list.</summary>
        public CombinedPage Page(int offset, int count) =>
            new CombinedPage(Sss.Map(Sss.Take(SssNative.se_sss_combined_page(H, (ulong)Math.Max(0, offset), (ulong)Math.Max(0, count)))));

        public void Dispose()
        {
            if (_h == IntPtr.Zero) return;
            SssNative.se_sss_combined_free(_h);
            _h = IntPtr.Zero;
        }
    }
}
