using System;
using System.IO;
using System.Linq;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Line regex over the library (Otzaria's line kind): the pattern's fixed words
        /// pick candidates, the texts decide them (locate: the whole line, every match), exact
        /// counts from the texts, book filter.</summary>
        private static void LineRegexTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "lineregex-" + Guid.NewGuid().ToString("N"));
            const string Alpha = "\u05d0\u05dc\u05e4\u05d4", Beta = "\u05d1\u05d9\u05ea", Gamma = "\u05d2\u05de\u05dc";
            string[] texts = { $"{Alpha} {Beta} {Gamma}", $"{Alpha} {Gamma}", $"{Beta} {Alpha}", $"(\u05d0) {Alpha} {Beta}" };
            using (var index = SeforimIndex.Create(root))
            {
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    for (int i = 0; i < texts.Length; i++)
                        w.Add(new LineDocument { LineId = 10 + i, Position = i, BookId = 1 + i / 2, Text = texts[i] });
                    w.Commit(null);
                }
                long[] Matching(SearchOptions o, out HitCounts counts)
                {
                    using var s = index.Search(o);
                    Check(s.CountNeedsText, "a line regex is decided by the texts");
                    var hits = s.AllHits().ToArray();
                    var lines = hits.Select(h => texts[h.LineId - 10]).ToArray();
                    var snippets = s.LocateBatch(lines);
                    s.CountBatch(lines);
                    counts = s.GetCounts();
                    return hits.Where((h, i) => snippets[i] != null).Select(h => h.LineId).ToArray();
                }
                var ids = Matching(new SearchOptions { LineRegex = $"/^{Alpha}[ ,]/" }, out var c);
                Check(ids.SequenceEqual(new long[] { 10, 11, 13 }), "^ anchors the line, past a leading (x): " + string.Join(",", ids));
                Check(c.Exact && c.Total == 3, "exact count from the texts: " + c.Total);
                ids = Matching(new SearchOptions { LineRegex = $"/{Alpha} .*{Gamma}$/" }, out _);
                Check(ids.SequenceEqual(new long[] { 10, 11 }), "a pattern across spaces: " + string.Join(",", ids));
                ids = Matching(new SearchOptions { LineRegex = $"/^{Alpha}[ ,]/", Books = new() { 2 } }, out c);
                Check(ids.SequenceEqual(new long[] { 13 }) && c.Total == 1, "book filter: " + string.Join(",", ids));
                using (var s = index.Search(new SearchOptions { LineRegex = $"/{Beta}[ ,]{Gamma}/" }))
                {
                    var one = s.Locate(texts[0]);
                    Check(one != null && one.Start == 0 && one.End == texts[0].Length && one.Marks.Length == 3
                          && one.Marks[0] == Alpha.Length + 1 && one.Marks[1] == Beta.Length + 1 + Gamma.Length,
                        "the snippet: the whole line, the match marked");
                    Check(one != null && !one.IsShort(8) && one.WindowWordCount == int.MaxValue,
                        "the whole line is never short (no window: the engine's u32::MAX), got " + one?.WindowWordCount);
                    Check(s.Locate(texts[1]) == null, "a candidate that does not match: no snippet");
                }
            }
            // a count takes in what arrived meanwhile: the hit count follows it (the
            // last batch is never lost behind a "complete")
            string two = Path.Combine(dir, "lineregex-two-" + Guid.NewGuid().ToString("N"));
            using (var index = SeforimIndex.Create(two))
            {
                string line = $"{Alpha} {Beta}";
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    for (int i = 0; i < 3000; i++)
                    {
                        w.Add(new LineDocument { LineId = i, Position = i, BookId = 1, Text = line });
                        if (i == 1500) w.Commit(null);
                    }
                    w.Commit(null);
                }
                using var s = index.SearchStreaming(new SearchOptions { LineRegex = $"/^{Alpha}[ ,]{Beta}$/" });
                s.Pull(1);
                System.Threading.Thread.Sleep(300); // the producer's next batch waits in the stream
                long first = s.HitCount;
                s.CountBatch(Enumerable.Repeat(line, (int)first).ToArray());
                while (!s.Pull(s.HitCount + 4096)) { }
                Check(s.HitCount == 3000, $"every hit taken in: {s.HitCount} (first {first})");
            }
            Directory.Delete(two, true);
            // Otzaria's cap: at most 100,000 matching lines, then truncated
            string many = Path.Combine(dir, "lineregex-many-" + Guid.NewGuid().ToString("N"));
            using (var index = SeforimIndex.Create(many))
            {
                string line = $"{Alpha} {Beta}";
                using (var w = index.OpenWriter(100_000_000, 1))
                {
                    for (int i = 0; i < 100_010; i++)
                        w.Add(new LineDocument { LineId = i, Position = i, BookId = 1 + i / 1000, Text = line });
                    w.Commit(null);
                }
                using var s = index.SearchStreaming(new SearchOptions { LineRegex = $"/^{Alpha}[ ,]{Beta}$/" });
                long counted = 0;
                while (true)
                {
                    s.Pull(counted + 8192);
                    long end = Math.Min(s.HitCount, counted + 8192);
                    if (end <= counted) break;
                    s.CountBatch(Enumerable.Repeat(line, (int)(end - counted)).ToArray());
                    counted = s.GetCounts().Validated;
                }
                var capped = s.GetCounts();
                Check(capped.Total == 100_000 && capped.Exact, "at most 100,000 matching lines: " + capped.Total);
                Check(s.GetInfo().Truncated, "the capped line regex reads as truncated");
            }
            Directory.Delete(many, true);
            Directory.Delete(root, true);
        }
    }
}
