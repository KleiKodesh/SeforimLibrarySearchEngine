using System;
using System.IO;
using System.Linq;
using KitveiHakodesh.Search;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>A search's matcher saved as bytes and opened after the index is closed and
        /// deleted (C ABI 97): the same snippets as the session gave, a pair of lines included; the
        /// window's words with 0 words of context as with 8; damaged bytes give their own error
        /// kind.</summary>
        private static void HighlighterTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "highlighter-" + Guid.NewGuid().ToString("N"));
            const string Alpha = "\u05d0\u05dc\u05e4\u05d4", Beta = "\u05d1\u05d9\u05ea", Gamma = "\u05d2\u05de\u05dc";
            string[] texts = { $"{Beta} {Alpha} {Gamma} {Alpha} {Beta}", $"{Gamma} {Alpha}", $"{Beta} {Gamma}", $"{Gamma} {Gamma}" };
            byte[] saved;
            string[] lines;
            string?[] nexts;
            string want;
            using (var index = SeforimIndex.Create(root))
            {
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    for (int i = 0; i < texts.Length; i++)
                        w.Add(new LineDocument { LineId = 10 + i, Position = i, BookId = 1, Text = texts[i] });
                    w.Commit(null);
                }
                SearchOptions Options(int context) =>
                    new SearchOptions(FtsQuerySyntax.Terms(Alpha + " " + Beta)) { CrossLine = true, WordWindows = true, ContextWords = context };
                using var s = index.Search(Options(8));
                var hits = s.AllHits().ToArray();
                Check(hits.Length == 2 && hits[1].NextLineId == 12, "one line and one pair of lines");
                saved = s.SaveMatcher();
                lines = hits.Select(h => texts[h.LineId - 10]).ToArray();
                nexts = hits.Select(h => h.NextLineId is long n ? texts[n - 10] : null).ToArray();
                var located = s.LocatePairs(lines, nexts);
                var terms = s.TakeNewTerms();
                want = string.Join(" | ", located.Select(x => Shown(x, terms)));
                Check(located[1]!.BreakAt == lines[1].Length, "the pair's snippet crosses the break");
                // two equally tight windows: the one in query order (words 3-4), not the first
                using var none = index.Search(Options(0));
                var windows = none.GetWindowWords(0, 10);
                Check(windows.Length == 2 && windows[0].Window.Equals(new WordWindow(0, 3, 4)) && windows[1].Window.IsNone,
                    "windows: in query order; none for a pair");
                var words = none.TakeNewTerms();
                Check(string.Join(",", windows[0].Terms.Select(t => words[t])) == Alpha + "," + Beta, "the window's own words, in its order");
                Check(string.Join(",", located[0]!.WindowTerms.Select(t => terms[t])) == Alpha + "," + Beta, "the same whatever the context");
                Check(none.GetWordWindows(0, 10).SequenceEqual(windows.Select(w => w.Window)), "the same windows as GetWordWindows");
            }
            Directory.Delete(root, true);
            using (var h = Highlighter.Open(saved, 8))
            {
                var got = h.Highlight(lines, nexts);
                var terms = h.TakeNewTerms();
                Check(string.Join(" | ", got.Select(x => Shown(x, terms))) == want, "the saved matcher gives the session's snippets");
                Check(h.Highlight(new[] { texts[3], lines[0] }) is { } two && two[0] == null && two[1] != null, "a text that does not match: null");
                Check(h.TakeNewTerms().Count == 0, "terms are given once");
            }
            using (var h = Highlighter.Open(saved, 0, allMatches: true))
                Check(h.Highlight(new[] { lines[0] })[0]!.Marks.Length == 4 * 3, "every match of the whole text");
            saved[saved.Length - 1] ^= 1;
            foreach (var bad in new[] { saved, saved.Take(20).ToArray(), Array.Empty<byte>() })
            {
                EngineErrorKind? kind = null;
                try { Highlighter.Open(bad, 8).Dispose(); }
                catch (SeforimEngineException e) { kind = e.Kind; }
                Check(kind == EngineErrorKind.SavedMatcher, "damaged bytes: their own error kind, got " + kind);
            }
        }

        /// <summary>All a snippet says, its term ids spelled out.</summary>
        private static string Shown(Snippet? s, System.Collections.Generic.IReadOnlyList<string> terms) => s == null ? "none"
            : $"{s.Score} {s.WordDistance} {s.WindowWordCount} {s.Start} {s.End} {s.Flags} {s.BreakAt} "
              + string.Join(",", Enumerable.Range(0, s.Marks.Length / 3).Select(i => $"{s.Marks[3 * i]}/{s.Marks[3 * i + 1]}/{terms[s.Marks[3 * i + 2]]}"))
              + " " + string.Join(",", s.WindowTerms.Select(t => terms[t]));
    }
}
