using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    /// <summary>
    /// Demo console:
    ///   build  [--db path] [--index dir] [--max-lines N] [--no-positions] [--keep-marks] [--heap-mb N] [--lines-per-commit N]
    ///   search [--db path] [--index dir] [--prefixes] [--suffixes] [--distance N] [--page-size N] [--pages N] query...
    ///   selftest [--dir path] [--keep] [--msgpack]   (C# corpus-pool and end-to-end tests on a small fixture)
    ///   semantic-selftest fixture.json native-library [--msgpack]   (the semantic search API on dev/semantic-test-library's set; .NET 10)
    ///   count  [--db path] [--index dir] [--prefixes] [--suffixes] [--distance N] [--ordered] [--cancel-after MS] query...
    ///   load   [--db path] [--index dir] --queries file [--searchers N] [--rounds R] [--commit-every MS] [--update-lines K] [--update-from P]
    ///          (issue #31: N concurrent searches while a writer commits K re-indexed lines every MS ms; see LoadCommand)
    ///   typespeed [--db path] [--index dir] [--runs N] [--page N] [--distance N] [--ordered] [--cross-line] [--same-section]
    ///          [--books 1,2,3] [--opt Name,Name] query...   (first-page time through the simple API; see TypeSpeedCommand)
    ///   resort [--db path] [--index dir] [--simulate-move-tenth]
    ///          (re-sort the index into the DB's current catalog order without re-indexing; see ResortCommand)
    ///   otzaria-feed | otzaria-build | otzaria-ensure | otzaria-needs-build | otzaria-locate
    ///          (Kitvei HaKodesh on Otzaria's index, in Otzaria's format; see OtzariaIndexCommand)
    /// The seforim.db path defaults to KitveiHakodesh's resolution order
    /// (registry choice, then Otzaria, then Zayit).
    /// </summary>
    internal static class Program
    {
        private static int Main(string[] args)
        {
            Console.OutputEncoding = Encoding.UTF8;
            if (args.Length == 0)
            {
                Console.Error.WriteLine("usage: build|search|count|dump|load|resort|update|substring|selftest|semantic-selftest|otzaria-* [--db path] [--index dir] ...");
                return 2;
            }
            string command = args[0];
            if (command == "selftest") return SelfTest.Run(args);
            if (command == "semantic-selftest") return SelfTest.RunSemantic(args.Skip(1).ToArray());
            // the other process of the selftest's two-process case (SelfTest.UpdateLock.cs)
            if (command == "lock-hold") return SelfTest.LockHold(args);
            // Kitvei HaKodesh on Otzaria's index (OtzariaIndexCommand)
            if (command.StartsWith("otzaria-", StringComparison.Ordinal)) return OtzariaIndexCommand.Run(command, args);
            string? db = Option(args, "--db") ?? ResolveSeforimDb();
            string index = Option(args, "--index") ?? Path.Combine(AppContext.BaseDirectory, "TantivyIndex");
            if (db == null || !File.Exists(db))
            {
                Console.Error.WriteLine("seforim.db not found; pass --db");
                return 2;
            }
            Console.Error.WriteLine($"db: {db}\nindex: {index}\nengine: {SeforimIndex.NativeVersion}  runtime: {System.Runtime.InteropServices.RuntimeInformation.FrameworkDescription}");

            if (command == "typespeed") return TypeSpeedCommand.Run(args, db, index);
            using var engine = new SeforimDbFtsEngine(index, new SeforimDbSqliteDataSource(db));
            if (command == "build") return Build(engine, args);
            if (command == "search") return Search(engine, args);
            if (command == "dump") return Dump(engine, args);
            if (command == "count") return Count(engine, args);
            if (command == "load") return LoadCommand.Run(engine, args);
            if (command == "resort") return ResortCommand.Run(engine, db, index, args);
            if (command == "update") return UpdateCommand.Run(engine, db, args);
            if (command == "substring") return SubstringDump(engine, args);
            Console.Error.WriteLine("unknown command " + command);
            return 2;
        }

        /// <summary><c>substring --cases file --out file</c> (issue G-K1 parity with FtsLib, the same
        /// format as dev/ftslib-parity FtsLibDump substring): each case line is
        /// <c>query TAB book:first..last,book:first..last</c>; each output line is the query, TAB,
        /// then DECLINED or the candidates as <c>book:lineIndex:lineId</c> joined by spaces, in
        /// the answer's order (Core's SubstringCandidates).</summary>
        private static int SubstringDump(SeforimDbFtsEngine engine, string[] args)
        {
            string cases = Option(args, "--cases") ?? throw new ArgumentException("--cases file");
            string outPath = Option(args, "--out") ?? throw new ArgumentException("--out file");
            using var w = new StreamWriter(outPath, false, new UTF8Encoding(false));
            foreach (var raw in File.ReadAllLines(cases, Encoding.UTF8))
            {
                if (string.IsNullOrWhiteSpace(raw) || raw.StartsWith("#")) continue;
                var parts = raw.Split('	');
                var ranges = new List<(int, int, int)>();
                foreach (var r in parts[1].Split(','))
                {
                    var bf = r.Split(':'); var fl = bf[1].Split(new[] { ".." }, StringSplitOptions.None);
                    ranges.Add((int.Parse(bf[0]), int.Parse(fl[0]), int.Parse(fl[1])));
                }
                var found = engine.SubstringCandidates(parts[0], ranges);
                w.WriteLine(parts[0] + "	" + (found == null ? "DECLINED" : string.Join(" ", found.Select(c => c.BookId + ":" + c.LineIndex + ":" + c.LineId))));
            }
            return 0;
        }

        private static int Build(SeforimDbFtsEngine engine, string[] args)
        {
            long maxLines = long.TryParse(Option(args, "--max-lines"), out var m) ? m : 0;
            // --heap-mb N: a fixed writer (N MB total, normal priority) instead of the auto mode; for profiling
            long heapBytes = long.TryParse(Option(args, "--heap-mb"), out var h) ? h * 1_000_000L : 0;
            // --lines-per-commit N: lines per commit (default: LineIndexAdapter's, 1,000,000); 0 = one commit at the end
            int linesPerCommit = int.TryParse(Option(args, "--lines-per-commit"), out var lpc) ? (lpc > 0 ? lpc : int.MaxValue) : LineIndexAdapter.DefaultLinesPerCommit;
            var options = new IndexOptions { Positions = !args.Contains("--no-positions"), KeepMarks = args.Contains("--keep-marks") };
            var sw = Stopwatch.StartNew();
            long lastShown = 0;
            var stages = new List<(string Name, TimeSpan Time)>();
            engine.Index.BuildLines((done, total) =>
            {
                if (done - lastShown >= 100_000 || done == total)
                {
                    Console.Error.WriteLine($"  indexed {done:N0} / {total:N0}  ({sw.Elapsed.TotalSeconds:F1}s)");
                    lastShown = done;
                }
            }, indexOptions: options, linesPerCommit: linesPerCommit, heapBytes: heapBytes, maxLines: maxLines, onStage: (name, t) =>
            {
                stages.Add((name, t));
                Console.Error.WriteLine($"  stage: {name}: {t.TotalSeconds:F1}s");
            }, onStageMemory: (name, mem) =>
                // issue #20: peak working set during the stage (sampled every 50 ms, raised to the
                // OS lifetime peak when the stage set it) and its rise over the stage's start
                Console.Error.WriteLine($"  stage memory: {name.Split('(')[0].Trim()}: {mem}"));
            if (engine.Index.LastReadQueueReport != null)
                Console.Error.WriteLine("  " + engine.Index.LastReadQueueReport);
            using (var self = Process.GetCurrentProcess())
            {
                Console.Error.WriteLine($"process peak working set: {self.PeakWorkingSet64 / 1e6:F1} MB");
                // Windows: the peak commit charge of the process (peak private bytes); not given elsewhere
                long peakPrivate = Environment.OSVersion.Platform == PlatformID.Win32NT ? self.PeakPagedMemorySize64 : 0;
                Console.Error.WriteLine(peakPrivate > 0 ? $"process peak private bytes: {peakPrivate / 1e6:F1} MB" : "process peak private bytes: n/a");
            }
            var state = engine.Index.ReadBuildState();
            Console.Error.WriteLine($"build: {state?.LinesDone:N0} lines, complete={state?.Complete} in {sw.Elapsed.TotalSeconds:F1}s");
            string? dir = Option(args, "--index");
            if (dir != null && Directory.Exists(dir))
            {
                var files = new DirectoryInfo(dir).GetFiles();
                long total = files.Sum(f => f.Length);
                Console.Error.WriteLine($"index size: {total / 1e6:F1} MB in {files.Length} files");
                foreach (var g in files.GroupBy(f => f.Extension).OrderByDescending(g => g.Sum(f => f.Length)))
                    Console.Error.WriteLine($"  {g.Key,-10} {g.Sum(f => f.Length) / 1e6,9:F1} MB");
                long fmi = files.Where(f => f.Extension == ".fmi").Sum(f => f.Length);
                Console.Error.WriteLine(fmi > 0 ? $"FM sidecar: {fmi / 1e6:F1} MB" : "FM sidecar: none (leading-* uses the walk)");
            }
            return 0;
        }

        private static int Search(SeforimDbFtsEngine engine, string[] args)
        {
            var words = args.Skip(1).Where((a, i) => !a.StartsWith("--", StringComparison.Ordinal)
                && (i == 0 || !new[] { "--db", "--index", "--distance", "--repeat", "--resume-after", "--page-size", "--pages" }.Contains(args[i]))).ToArray();
            string query = string.Join(" ", words);
            int distance = int.TryParse(Option(args, "--distance"), out var d) ? d : int.MaxValue;
            var wordOptions = new WalkOptions
            {
                IgnoreQuotes = !args.Contains("--exact-quotes"),
                ExactQuotes = args.Contains("--exact-quotes"),
                GrammarPrefixes = args.Contains("--prefixes"),
                GrammarSuffixes = args.Contains("--suffixes"),
            };

            // First batch = from the search call to the first page (256 hits with line text
            // and snippet) in the caller's hands, the index already open (the same definition
            // as FtsLibDump search and the Otzaria driver; see dev/full-library-runs/search_report.py).
            // The seforim.db connection is opened (pooled) inside the first search.
            // --repeat N: N searches in this process (search 1 = cold, then warm).
            var openSw = Stopwatch.StartNew();
            bool built = engine.Index.IsBuilt;
            Console.Error.WriteLine($"open: index {openSw.Elapsed.TotalMilliseconds:F0} ms (built={built})");
            int repeat = int.TryParse(Option(args, "--repeat"), out var rp) && rp > 1 ? rp : 1;
            // --resume-after <lineId>: Core's ftsSearchStream resume (277de7a9), through the
            // ported coordinator: the first frame carries Restarted when the line cannot be placed.
            int resumeAfterLineId = int.TryParse(Option(args, "--resume-after"), out int ra) && ra > 0 ? ra : 0;
            var coordinator = new SeforimDbFtsIndexCoordinator(engine) { WordOptions = wordOptions };
            // Page-by-page display (KitveiHakodesh's snippet model, the page's ensureSnippets): the
            // first page renders from the texts seeded on the stream (Core SeedSnippetTexts, the
            // first 100 hits); a later page asks the coordinator for its rows' texts
            // (ftsSnippetTexts, at most 200 ids per request, short rows with their neighbour
            // context in the same statement), with the list's lookahead, cached.
            int pageSize = int.TryParse(Option(args, "--page-size"), out var ps) && ps > 0 ? ps : 10;
            int pages = int.TryParse(Option(args, "--pages"), out var pg) && pg > 0 ? pg : 1;
            for (int run = 1; run <= repeat; run++)
            {
            var terms = new List<string>();   // the receiver's table: NewTerms appended per frame
            var sw = Stopwatch.StartNew();
            TimeSpan? first = null;
            int total = 0, frames = 0, printedPages = run == 1 ? 0 : pages;
            var all = new List<FtsHit>();   // every hit so far, in display order (descriptors only)
            var cache = new FtsSnippetTextCache((ids, shorts) => Task.FromResult(coordinator.SnippetTexts(ids, shorts)));
            // index with positions: a finished row adds its matched terms to the receiver's table
            cache.OnNewTerms = terms.AddRange;
            string? error = null;
            int unreadableRows = 0;
            string? unreadableError = null;
            coordinator.StreamSearch(query, distance, requireOrdered: false, contextWords: 8, chunk =>
            {
                if (frames++ == 0 && chunk.Restarted)
                    Console.Error.WriteLine("restarted: true (the resume line cannot be placed; results are from the start)");
                if (!chunk.Ready) error = "index not built";
                if (chunk.Error != null) error = chunk.Error;
                if (chunk.Done) { unreadableRows = chunk.UnreadableRowCount; unreadableError = chunk.UnreadableError; }
                terms.AddRange(chunk.NewTerms);
                if (chunk.Results.Count > 0) first ??= sw.Elapsed;
                total += chunk.Results.Count;
                cache.Seed(chunk.SnippetTexts);
                all.AddRange(chunk.Results);
                // the first page as soon as its rows are in (the seeded texts cover it)
                if (printedPages == 0 && all.Count >= pageSize) PrintPage(all, cache, printedPages++, pageSize);
                return Task.CompletedTask;
            }, System.Threading.CancellationToken.None, resumeAfterLineId).GetAwaiter().GetResult();
            if (error != null) { Console.Error.WriteLine("search failed: " + error); return 1; }
            while (printedPages < pages && printedPages * pageSize < all.Count) PrintPage(all, cache, printedPages++, pageSize);
            if (run == 1)
                Console.Error.WriteLine($"snippet texts: {cache.Requests} on-demand requests (at most {FtsSnippetTextCache.FetchBatch} ids each)");
            if (HostTiming.Enabled) Console.Error.WriteLine(HostTiming.Report());
            Console.Error.WriteLine($"search: {total:N0} hits in {sw.Elapsed.TotalMilliseconds:F0} ms " +
                                    $"(first batch {first?.TotalMilliseconds:F0} ms); terms: {string.Join(", ", terms)}");
            if (unreadableRows > 0)
                Console.Error.WriteLine($"{unreadableRows} rows unreadable (first: {unreadableError})");
            }
            return 0;
        }

        /// <summary>Exact totals (all lines and per book) for one query, timed.</summary>
        private static int Count(SeforimDbFtsEngine engine, string[] args)
        {
            var words = args.Skip(1).Where((a, i) => !a.StartsWith("--", StringComparison.Ordinal)
                && (i == 0 || !new[] { "--db", "--index", "--distance", "--cancel-after" }.Contains(args[i]))).ToArray();
            string query = string.Join(" ", words);
            int distance = int.TryParse(Option(args, "--distance"), out var d) ? d : int.MaxValue;
            var options = new TantivySearchOptions
            {
                WordOptions = new WalkOptions
                {
                    IgnoreQuotes = !args.Contains("--exact-quotes"),
                    ExactQuotes = args.Contains("--exact-quotes"),
                    GrammarPrefixes = args.Contains("--prefixes"),
                    GrammarSuffixes = args.Contains("--suffixes"),
                },
                MaxWordDistance = distance >= int.MaxValue ? (int?)null : distance,
                RequireOrdered = args.Contains("--ordered"),
            };
            // --cancel-after N: cancel the count after N ms (cancellation smoke test)
            using var cts = int.TryParse(Option(args, "--cancel-after"), out var ca)
                ? new System.Threading.CancellationTokenSource(ca) : new System.Threading.CancellationTokenSource();
            var sw = Stopwatch.StartNew();
            HitCounts counts;
            SearchInfo info;
            try { counts = engine.Index.CountByBook(query, options, cts.Token, 4096, out info); }
            catch (OperationCanceledException)
            {
                Console.Error.WriteLine($"count: cancelled after {sw.Elapsed.TotalMilliseconds:F0} ms");
                return 3;
            }
            Console.Error.WriteLine($"count: {counts.Total:N0} lines in {counts.ByBook.Count:N0} books " +
                                    $"(hits validated {counts.Validated:N0}, exact={counts.Exact}) in " +
                                    (sw.Elapsed.TotalSeconds < 1 ? $"{sw.Elapsed.TotalMilliseconds:F0} ms" : $"{sw.Elapsed.TotalMinutes:F2} min"));
            foreach (var notice in info.Notices)
                Console.Error.WriteLine($"notice: {notice}");
            if (info.Truncated)
                Console.Error.WriteLine("truncated: a walk hit its expansion cap");
            foreach (var kv in counts.ByBook.OrderByDescending(kv => kv.Value).Take(5))
                Console.WriteLine($"book {kv.Key}: {kv.Value:N0}");
            return 0;
        }

        /// <summary>
        /// Parity dump (same format as dev/ftslib-parity/FtsLibDump): for each query in
        /// --queries (one per line, optional "\t&lt;maxWordDistance&gt;"), writes
        /// --out/&lt;n&gt;.jsonl with a header line and one JSON line per hit.
        /// </summary>
        private static int Dump(SeforimDbFtsEngine engine, string[] args)
        {
            string queries = Option(args, "--queries") ?? throw new ArgumentException("--queries");
            string outDir = Option(args, "--out") ?? throw new ArgumentException("--out");
            int maxHits = int.TryParse(Option(args, "--max-hits"), out var mh) ? mh : 2000;
            // --ketiv: FtsLib's expandKetiv through the demo's host layer (ktiv with FtsLib's rules).
            var dumpWordOptions = args.Contains("--ketiv")
                ? new WalkOptions { IgnoreQuotes = true, KtivMaleHaser = true, KtivRules = KtivRules.FtsLib }
                : null;
            Directory.CreateDirectory(outDir);
            int n = 0;
            foreach (var raw in File.ReadAllLines(queries, Encoding.UTF8))
            {
                if (string.IsNullOrWhiteSpace(raw) || raw.StartsWith("#", StringComparison.Ordinal)) continue;
                var parts = raw.Split('\t');
                string query = parts[0];
                int distance = parts.Length > 1 ? int.Parse(parts[1]) : int.MaxValue;
                var terms = new FtsTermTable();
                var unreadable = new SeforimDbFtsUnreadableRows();
                var sw = Stopwatch.StartNew();
                int count = 0;
                using (var w = new StreamWriter(Path.Combine(outDir, n + ".jsonl"), false, new UTF8Encoding(false)))
                {
                    w.WriteLine("{\"query\":" + JsonStr(query) + ",\"distance\":" + distance + "}");
                    foreach (var batch in new SeforimDbFtsSearcher().SearchInBatches(
                                 engine, query, distance, false, SeforimDbFtsSearcher.DefaultContextWords, dumpWordOptions, terms,
                                 unreadable: unreadable))
                    {
                        // index with positions: the hits' descriptors are finished with their texts
                        SeforimDbFtsSearcher.FinishPending(engine, batch.Hits);
                        var all = terms.All();
                        foreach (var h in batch.Hits)
                        {
                            if (count++ >= maxHits) break;
                            var sb = new StringBuilder();
                            sb.Append("{\"line\":").Append(h.LineId).Append(",\"book\":").Append(h.BookId)
                              .Append(",\"dist\":").Append(h.WordDistance)
                              .Append(",\"start\":").Append(h.SnippetStart).Append(",\"end\":").Append(h.SnippetEnd)
                              .Append(",\"flags\":").Append(h.SnippetFlags)
                              .Append(",\"marks\":[");
                            for (int i = 0; i + 2 < h.SnippetMarks.Length; i += 3)
                            {
                                if (i > 0) sb.Append(',');
                                sb.Append('[').Append(h.SnippetMarks[i]).Append(',').Append(h.SnippetMarks[i + 1]).Append(',')
                                  .Append(JsonStr(all[h.SnippetMarks[i + 2]])).Append(']');
                            }
                            w.WriteLine(sb.Append("]}").ToString());
                        }
                        if (count >= maxHits) break;
                    }
                }
                Console.Error.WriteLine($"[tantivy] #{n} \"{query}\" dist={distance}: {count} hits in {sw.ElapsedMilliseconds} ms" +
                                        (unreadable.Count > 0 ? $"; {unreadable.Count} rows unreadable (first: {unreadable.FirstError})" : ""));
                n++;
            }
            return 0;
        }

        private static string JsonStr(string s)
        {
            var sb = new StringBuilder("\"");
            foreach (char c in s)
            {
                if (c == '"') sb.Append("\\\"");
                else if (c == '\\') sb.Append("\\\\");
                else if (c < 0x20) sb.Append("\\u").Append(((int)c).ToString("x4"));
                else sb.Append(c);
            }
            return sb.Append('"').ToString();
        }

        /// <summary>One page of hits (rows <paramref name="page"/> * size ..), its texts taken from
        /// the cache: fetched on demand with the list's lookahead (60 ahead, 20 behind) when the
        /// seeded ones do not cover it.</summary>
        private static void PrintPage(List<FtsHit> all, FtsSnippetTextCache cache, int page, int size)
        {
            int from = page * size, count = Math.Min(size, all.Count - from);
            if (count <= 0) return;
            cache.EnsureAround(all, from, count).GetAwaiter().GetResult();
            Console.WriteLine($"-- page {page + 1} (rows {from + 1}-{from + count}) --");
            for (int i = from; i < from + count; i++)
            {
                var hit = all[i];
                bool isShort = (hit.SnippetFlags & FtsHit.SnippetFlagShort) != 0;
                // the matched line, plus plain neighbour context for a short window
                var text = cache.TextOf(hit.LineId, isShort);
                string rendered = text == null ? "" : Render(text.Text, hit);
                if (text != null && isShort) rendered = WithContext(rendered, text, hit, 8);
                Console.WriteLine($"{i + 1}. line {hit.LineId} book {hit.BookId} dist {hit.WordDistance}: " + rendered);
            }
        }

        /// <summary>Plain-text rendering of a descriptor: tags stripped, marks in [ ].</summary>
        private static string Render(string text, FtsHit hit)
        {
            var sb = new StringBuilder();
            if ((hit.SnippetFlags & FtsHit.SnippetFlagLeadingEllipsis) != 0) sb.Append('…');
            int pos = hit.SnippetStart, end = Math.Min(hit.SnippetEnd, text.Length);
            for (int i = 0; i + 2 < hit.SnippetMarks.Length; i += 3)
            {
                int s = hit.SnippetMarks[i], l = hit.SnippetMarks[i + 1];
                if (s < pos || s >= end) continue;
                sb.Append(StripTags(text.Substring(pos, s - pos))).Append('[')
                  .Append(StripTags(text.Substring(s, Math.Min(l, end - s)))).Append(']');
                pos = Math.Min(s + l, end);
            }
            if (pos < end) sb.Append(StripTags(text.Substring(pos, end - pos)));
            if ((hit.SnippetFlags & FtsHit.SnippetFlagTrailingEllipsis) != 0) sb.Append('…');
            return sb.ToString();
        }

        /// <summary>The page's withContext (KitveiHakodesh fullTextSearchSnippets.ts): plain
        /// context for a short window, the last <paramref name="words"/> words of Before and the
        /// first of After, stripped like the window, with "…" where the context is cut. A side
        /// the window itself already cut (its own "…") gets no context.</summary>
        private static string WithContext(string window, FtsSnippetText text, FtsHit hit, int words)
        {
            int flags = hit.SnippetFlags;
            string result = window;
            if (text.Before.Length > 0 && (flags & FtsHit.SnippetFlagLeadingEllipsis) == 0)
            {
                var all = StripTags(text.Before).Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
                var kept = all.Skip(Math.Max(0, all.Length - words)).ToArray();
                if (kept.Length > 0) result = (kept.Length < all.Length ? "…" : "") + string.Join(" ", kept) + " " + result;
            }
            if (text.After.Length > 0 && (flags & FtsHit.SnippetFlagTrailingEllipsis) == 0)
            {
                var all = StripTags(text.After).Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
                var kept = all.Take(words).ToArray();
                if (kept.Length > 0) result = result + " " + string.Join(" ", kept) + (kept.Length < all.Length ? "…" : "");
            }
            return result;
        }

        private static string StripTags(string s)
        {
            var sb = new StringBuilder(s.Length);
            bool inTag = false;
            foreach (char c in s)
            {
                if (c == '<') inTag = true;
                else if (c == '>') inTag = false;
                else if (!inTag) sb.Append(c);
            }
            return sb.ToString();
        }

        internal static string? OptionOf(string[] args, string name) => Option(args, name);

        private static string? Option(string[] args, string name)
        {
            int i = Array.IndexOf(args, name);
            return i >= 0 && i + 1 < args.Length ? args[i + 1] : null;
        }

        /// <summary>KitveiHakodesh's order: Otzaria, then Zayit (registry choice omitted
        /// to stay cross-platform; pass --db to override). Each app's data folder per OS:
        /// %APPDATA% (Windows), ~/Library/Application Support (macOS),
        /// ~/.local/share (Linux); the same list as dev/full-library-runs/find_or_download_seforim_db.py.</summary>
        private static string? ResolveSeforimDb()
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
    }
}
