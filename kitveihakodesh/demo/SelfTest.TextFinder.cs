using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using KitveiHakodesh.Search;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Find in texts with no index (C ABI 71, TextFinder): the library search's
        /// words + flags on given texts equal the indexed search on the same texts (the matching
        /// texts; the C# package has no all-matches mode, so the marks are checked to hold the
        /// indexed snippet's), for word signs, distance and order; cancel.</summary>
        private static void TextFinderTest(string unusedDb, string dir)
        {
            string[] texts =
            {
                "ויאמר משה אל העם", "והתורה ניתנה למשה", "<b>תורה</b> צוה לנו משה",
                "אמר רבי יוחנן", "רבי יוחנן אמר", "רבי שמעון ורבי יוחנן אמרו",
            };
            string root = Path.Combine(dir, "textfinder-" + Guid.NewGuid().ToString("N"));
            using var index = SeforimIndex.Create(root);
            using (var w = index.OpenWriter(50_000_000, 1))
            {
                for (int i = 0; i < texts.Length; i++)
                    w.Add(new LineDocument { LineId = i, Position = i, BookId = 0, Text = texts[i] });
                w.Commit(null);
            }
            string Indexed(SearchOptions o, TextMatches found)
            {
                using var s = index.Search(o);
                var hits = s.AllHits().ToArray();
                var snippets = s.LocateBatch(hits.Select(h => texts[h.LineId]).ToArray());
                var lines = new List<string>();
                for (int i = 0; i < hits.Length; i++)
                {
                    if (snippets[i] == null) continue;
                    // every mark of the best window is one of the found marks (same start and length)
                    var all = found.Matches.FirstOrDefault(m => m.Text == hits[i].LineId);
                    var have = all == null ? new HashSet<(int, int)>()
                        : new HashSet<(int, int)>(Enumerable.Range(0, all.Marks.Length / 3).Select(k => (all.Marks[3 * k], all.Marks[3 * k + 1])));
                    var m = snippets[i]!.Marks;
                    bool covered = Enumerable.Range(0, m.Length / 3).All(k => have.Contains((m[3 * k], m[3 * k + 1])));
                    lines.Add(hits[i].LineId + (covered ? "" : "!"));
                }
                return string.Join(";", lines);
            }
            string Found(TextMatches m) => string.Join(";", m.Matches.Select(x => x.Text.ToString()));
            var cases = new (string Name, SearchOptions Options)[]
            {
                ("FtsLib signs: %prefix, fuzzy", new SearchOptions(FtsQuerySyntax.Terms("%תורה משה~1"))),
                ("FtsLib signs: wildcard", new SearchOptions(FtsQuerySyntax.Terms("יוחנ* אמר"))),
                ("distance 1, in order", new SearchOptions(FtsQuerySyntax.Terms("רבי אמר")) { MaxWordDistance = 1, RequireOrdered = true }),
                ("phrase", new SearchOptions(FtsQuerySyntax.Terms("\"רבי יוחנן\""))),
                ("negative word", new SearchOptions(FtsQuerySyntax.Terms("רבי -שמעון"))),
            };
            foreach (var (name, o) in cases)
            {
                var found = TextFinder.Find(o, texts);
                Check(found.Matches.Count > 0, name + ": something found");
                string want = Indexed(o, found), got = Found(found);
                Check(got == want, $"{name}: equals the indexed search: got {got}, want {want}");
            }
            var one = TextFinder.Find(new SearchOptions(FtsQuerySyntax.Terms("משה")), texts);
            Check(one.Terms.SequenceEqual(new[] { "משה" }) && one.Matches[0].Marks.SequenceEqual(new[] { 6, 3, 0 }),
                "marks: UTF-16 offsets, term ids into Terms");
            using var cts = new System.Threading.CancellationTokenSource();
            cts.Cancel();
            bool cancelled = false;
            try { TextFinder.Find(new SearchOptions(FtsQuerySyntax.Terms("משה")), texts, cts.Token); }
            catch (OperationCanceledException) { cancelled = true; }
            Check(cancelled, "a cancelled token throws OperationCanceledException");
        }
    }
}
