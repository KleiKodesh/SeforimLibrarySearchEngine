using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.Linq;
using System.Reflection;
using KitveiHakodesh.Search;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch;

namespace SeforimSearch.Demo
{
    /// <summary>
    /// <c>typespeed --db path --index dir [--runs N] [--page N] [--distance N] [--ordered] [--cross-line]
    /// [--same-section] [--books 1,2,3] [--opt Name,Name] query...</c>: the time to the first page of
    /// ready results through the simple C# API the app calls (CONTRIBUTING.md "Search speed"):
    /// <see cref="SeforimIndex.SearchStreaming"/> with a <see cref="SearchOptions"/> built from the
    /// app's FtsLib syntax (<see cref="FtsQuerySyntax.Terms"/>), <see cref="SearchSession.Pull"/> to the
    /// page, <see cref="SearchSession.GetHits"/>, the page's texts and placements from seforim.db in one
    /// statement, <see cref="SearchSession.LocateBatch"/> (or <see cref="SearchSession.LocatePairs"/>), and
    /// the short rows' neighbour context in one more statement: the same steps as the Dart package's
    /// <c>SeforimLibrary.search</c> first page. The clock starts at the search call and stops when the
    /// page's rows (text + snippet) are ready; the session is then disposed (the rest of the list is not
    /// a goal). The index and the seforim.db connection are opened before the clock (timed apart), as an
    /// app keeps them open. Run 0 = cold (the process's first search), then <c>--runs</c> warm runs
    /// (default 5). One JSON line per run on stdout. <c>--opt</c> sets <see cref="SearchOptions"/> bool
    /// properties by name (e.g. <c>GrammarPrefixes,KtivMaleHaser</c>).
    /// </summary>
    internal static class TypeSpeedCommand
    {
        public static int Run(string[] args, string db, string index)
        {
            var valued = new[] { "--db", "--index", "--runs", "--page", "--distance", "--books", "--opt" };
            var words = args.Skip(1).Where((a, i) => !a.StartsWith("--", StringComparison.Ordinal)
                && !valued.Contains(args[i])).ToArray();
            string query = string.Join(" ", words);
            int runs = int.TryParse(Program.OptionOf(args, "--runs"), out var r) ? r : 5;
            int page = int.TryParse(Program.OptionOf(args, "--page"), out var p) && p > 0 ? p : 50;

            var open = Stopwatch.StartNew();
            using var ix = SeforimIndex.Open(index);
            using var corpus = new SeforimDbFtsCorpus(db);
            corpus.FetchPlacements(new long[] { 1 });   // the connection open, as an app's kept connection
            bool positions = ix.GetInfo().Positions;
            Console.WriteLine("{\"open_ms\":" + Ms(open) + "}");

            var options = new SearchOptions(FtsQuerySyntax.Terms(query))
            {
                CrossLine = args.Contains("--cross-line"),
                SameSection = args.Contains("--same-section"),
                RequireOrdered = args.Contains("--ordered"),
                WordWindows = positions,
            };
            if (int.TryParse(Program.OptionOf(args, "--distance"), out var d)) options.MaxWordDistance = d;
            if (Program.OptionOf(args, "--books") is string books)
                options.Books = books.Split(',').Select(b => long.Parse(b.Trim(), CultureInfo.InvariantCulture)).ToList();
            foreach (var name in (Program.OptionOf(args, "--opt") ?? "").Split(new[] { ',' }, StringSplitOptions.RemoveEmptyEntries))
            {
                var prop = typeof(SearchOptions).GetProperty(name.Trim(), BindingFlags.Public | BindingFlags.Instance);
                if (prop == null || prop.PropertyType != typeof(bool)) { Console.Error.WriteLine("--opt: no bool property " + name); return 2; }
                prop.SetValue(options, true);
            }

            for (int run = 0; run <= runs; run++)
            {
                var sw = Stopwatch.StartNew();
                int rows, snippets;
                long hits;
                bool complete;
                using var cts = new System.Threading.CancellationTokenSource();
                using (var s = ix.SearchStreaming(options, cts.Token))
                {
                    if (!s.IsComplete && s.HitCount < page) s.Pull(page);
                    var placed = s.GetHits(0, (int)Math.Min(page, s.HitCount));
                    var ids = placed.Select(h => h.LineId).Concat(placed.Where(h => h.NextLineId != null).Select(h => h.NextLineId!.Value)).Distinct().ToList();
                    var texts = new Dictionary<long, string>(ids.Count);
                    var where = new Dictionary<long, FtsDocumentPlacement>(ids.Count);
                    foreach (var (id, text, placement) in corpus.FetchPlacedDocuments(ids)) { texts[id] = text; where[id] = placement; }
                    var lineTexts = placed.Select(h => texts.TryGetValue(h.LineId, out var t) ? t : "").ToList();
                    var found = placed.Any(h => h.NextLineId != null)
                        ? s.LocatePairs(lineTexts, placed.Select(h => h.NextLineId is long n && texts.TryGetValue(n, out var t) ? t : null).ToList())
                        : s.LocateBatch(lineTexts);
                    var shortIds = new List<long>();
                    for (int i = 0; i < placed.Length; i++)
                        if (placed[i].NextLineId == null && found[i] is Snippet sn && sn.IsShort(s.ContextWords)) shortIds.Add(placed[i].LineId);
                    var context = shortIds.Count == 0 ? new List<FtsSnippetText>() : corpus.FetchSnippetTexts(shortIds, shortIds);
                    rows = placed.Length;
                    snippets = found.Count(x => x != null);
                    hits = s.HitCount;
                    complete = s.IsComplete;
                    GC.KeepAlive(context);
                    GC.KeepAlive(where);
                    cts.Cancel();   // the page is shown: the rest of the stream stops, as a new search would stop it
                }
                Console.WriteLine("{\"run\":" + run + ",\"first_ms\":" + Ms(sw) + ",\"rows\":" + rows + ",\"snippets\":" + snippets +
                                  ",\"hits_so_far\":" + hits + ",\"complete\":" + (complete ? "true" : "false") + "}");
            }
            return 0;
        }

        private static string Ms(Stopwatch sw) => sw.Elapsed.TotalMilliseconds.ToString("F3", CultureInfo.InvariantCulture);
    }
}
