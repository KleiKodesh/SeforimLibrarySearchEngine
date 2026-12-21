using System;
using System.Collections.Generic;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using KitveiHakodesh.Db.FullText;
using KitveiHakodesh.Search;
using SeforimSearch.Engine;

namespace KitveiHakodesh
{
    /// <summary>How one search runs: the words' options (the app parsed the query's syntax
    /// into words + flags), word distance, order, context.</summary>
    public sealed class SearchSettings
    {
        public WalkOptions Words { get; set; } = new WalkOptions { IgnoreQuotes = true, KtivRules = KtivRules.FtsLib };
        /// <summary>Null: no distance limit.</summary>
        public int? MaxWordDistance { get; set; }
        public bool RequireOrdered { get; set; }
        public int ContextWords { get; set; } = SeforimDbFtsSearcher.DefaultContextWords;
    }

    /// <summary>
    /// KitveiHakodesh's thin app API: full-text search over seforim.db with the engine. One
    /// object per (seforim.db, index folder). Every search is cancellable: by its token, by
    /// <see cref="Cancel"/>, and a new search cancels the previous one.
    /// </summary>
    public sealed class KitveiHakodeshSearch : IDisposable
    {
        private readonly SeforimDbFtsEngine _engine;

        public KitveiHakodeshSearch(string dbPath, string indexDir)
        {
            DbPath = dbPath;
            IndexDir = indexDir;
            _engine = new SeforimDbFtsEngine(indexDir, new SeforimDbSqliteDataSource(dbPath));
        }

        public string DbPath { get; }
        public string IndexDir { get; }
        public static string EngineVersion => SeforimIndex.NativeVersion;

        /// <summary>The host layer under the API (tests and tools only).</summary>
        internal SeforimDbFtsEngine Host => _engine;

        /// <summary>seforim.db in KitveiHakodesh's resolution order (Otzaria, then Zayit); null if none.</summary>
        public static string? FindSeforimDb()
        {
            string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            var bases = new List<string> { Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData) };
            if (!string.IsNullOrEmpty(home))
            {
                bases.Add(Path.Combine(home, "Library", "Application Support"));
                bases.Add(Path.Combine(home, ".local", "share"));
            }
            foreach (string b in bases)
            {
                if (string.IsNullOrEmpty(b)) continue;
                foreach (var p in new[]
                         {
                             Path.Combine(b, "otzaria", "books", "seforim.db"),
                             Path.Combine(b, "io.github.kdroidfilter.seforimapp", "databases", "seforim.db"),
                         })
                    if (File.Exists(p)) return p;
            }
            return null;
        }

        // ── index ──

        public bool IsBuilt => _engine.Index.IsBuilt;

        /// <summary>Builds (or resumes) the index from seforim.db: feed, merge, FM sidecar.</summary>
        public void Build(IndexOptions options, Action<long, long>? onProgress = null, CancellationToken ct = default,
                          int linesPerCommit = TantivySeforimIndex.DefaultLinesPerCommit, long heapBytes = 0, long maxLines = 0,
                          Action<string, TimeSpan>? onStage = null, Action<string, string>? onStageMemory = null)
            => _engine.Index.BuildLines(onProgress, ct, options, linesPerCommit, heapBytes, maxLines, onStage,
                onStageMemory == null ? null : (name, mem) => onStageMemory(name, mem.ToString()));

        /// <summary>The last build's read-queue report (null when none).</summary>
        public string? LastBuildReport => _engine.Index.LastReadQueueReport;

        /// <summary>Lines indexed and whether the build is complete (null: no index).</summary>
        public (long Lines, bool Complete)? BuildStatus
        {
            get
            {
                var s = _engine.Index.ReadBuildState();
                return s == null ? null : ((long, bool)?)(s.LinesDone, s.Complete);
            }
        }

        // ── search ──

        /// <summary>The app's search stream (KitveiHakodesh's page): frames of hits with their
        /// snippet descriptors, new terms and the first rows' texts; builds or updates the index
        /// first when needed.</summary>
        public Task StreamSearch(string query, SearchSettings settings, Func<FtsStreamChunk, Task> onChunk,
                                 CancellationToken ct = default, long resumeAfterLineId = 0)
        {
            var coordinator = new SeforimDbFtsIndexCoordinator(_engine) { WordOptions = settings.Words };
            return coordinator.StreamSearch(query, settings.MaxWordDistance ?? int.MaxValue, settings.RequireOrdered,
                settings.ContextWords, onChunk, ct, resumeAfterLineId);
        }

        /// <summary>Rows' display texts (short rows with their neighbour context).</summary>
        public List<FtsSnippetText> SnippetTexts(IReadOnlyList<long> lineIds, IReadOnlyList<long> shortLineIds)
            => new SeforimDbFtsIndexCoordinator(_engine).SnippetTexts(lineIds, shortLineIds);

        /// <summary>Every hit, batch by batch, with finished snippet descriptors (the term ids
        /// index <paramref name="terms"/>).</summary>
        public IEnumerable<SeforimDbFtsHitBatch> Search(string query, SearchSettings settings, FtsTermTable terms,
                                                        CancellationToken ct = default, SeforimDbFtsUnreadableRows? unreadable = null)
            => new SeforimDbFtsSearcher().SearchInBatches(_engine, query, settings.MaxWordDistance ?? int.MaxValue,
                settings.RequireOrdered, settings.ContextWords, settings.Words, terms, ct, unreadable: unreadable);

        /// <summary>Exact totals: lines passing, per book.</summary>
        public HitCounts Count(string query, SearchSettings settings, CancellationToken ct, out SearchInfo info)
            => _engine.Index.CountByBook(query, new TantivySearchOptions
            {
                WordOptions = settings.Words,
                MaxWordDistance = settings.MaxWordDistance,
                RequireOrdered = settings.RequireOrdered,
                ContextWords = settings.ContextWords,
            }, ct, 4096, out info);

        /// <summary>Substring find over book line ranges (Core's SubstringCandidates); null = declined.</summary>
        public List<(int BookId, int LineIndex, long LineId)>? SubstringCandidates(string query, IReadOnlyList<(int BookId, int First, int Last)> ranges)
            => _engine.SubstringCandidates(query, ranges);

        /// <summary>Cancels the running search (a Cancel button).</summary>
        public void Cancel() => _engine.Index.CancelCurrentSearch();

        public void Dispose() => _engine.Dispose();
    }
}
