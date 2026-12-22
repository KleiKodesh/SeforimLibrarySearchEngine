using System;
using System.IO;
using System.Linq;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Lines built of parts (C ABI 83, <see cref="IndexOptions.TextParts"/>): a line and its parts are
        /// one document (all / most words, the negative query, counts once), no phrase spans two parts, the
        /// snippet marks land on the joined text; an index without the option reads the same text as before.</summary>
        private static void TextPartsTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "text-parts-" + Guid.NewGuid().ToString("N"));
            SeforimIndex Build(string name, bool parts)
            {
                var index = SeforimIndex.Create(Path.Combine(root, name), new IndexOptions { TextParts = parts });
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    w.Add(new LineDocument { LineId = 1, Position = 0, BookId = 1, Text = "alpha beta", Parts = new[] { "gamma delta" } });
                    w.AddLines(new[]
                    {
                        new LineDocument { LineId = 2, Position = 1, BookId = 1, Text = "alpha gamma" },
                        new LineDocument { LineId = 3, Position = 2, BookId = 1, Text = "beta", Parts = new[] { "alpha" } },
                    });
                    w.Commit(null);
                }
                return index;
            }
            string Ids(SeforimIndex index, SearchOptions o)
            {
                using var s = index.Search(o);
                return string.Join(",", s.AllHits().Select(h => h.LineId));
            }
            WordSpec[] Words(params string[] w) => w.Select(x => new WordSpec(x)).ToArray();
            string joined = LineParts.Join("alpha beta", new[] { "gamma delta" });
            Check(joined == "alpha beta\u001Fgamma delta" && LineParts.FirstPart(joined) == "alpha beta", "LineParts.Join / FirstPart");

            using (var index = Build("parts", true))
            {
                Check(index.GetInfo().TextParts, "info: the index reads parts");
                Check(Ids(index, new SearchOptions(Words("alpha", "gamma"))) == "1,2", "all words: the line with its parts");
                Check(Ids(index, new SearchOptions(Words("alpha", "beta", "delta")) { WordMatch = WordMatch.MostWords() }) == "1,3",
                      "most words: the line with its parts");
                var negative = new[] { new WordSpec("alpha"), new WordSpec("delta", new WordOptions { Exclude = true }) };
                Check(Ids(index, new SearchOptions(negative)) == "2,3", "the negative query sees the parts");
                Check(Ids(index, new SearchOptions(Words("beta", "gamma")) { MaxWordDistance = 0, RequireOrdered = true }) == "",
                      "no phrase across a part break");
                using (var s = index.Search(new SearchOptions(Words("gamma", "delta")) { MaxWordDistance = 0, RequireOrdered = true }))
                {
                    Check(s.AllHits().Select(h => h.LineId).SequenceEqual(new long[] { 1 }), "a phrase inside a part");
                    var snippet = s.Locate(joined);
                    Check(snippet != null && joined.Substring(snippet.Marks[0], snippet.Marks[1]) == "gamma",
                          "the marks are on the joined text");
                }
            }
            using (var index = Build("plain", false))
            {
                Check(!index.GetInfo().TextParts, "info: no parts");
                Check(Ids(index, new SearchOptions(Words("beta", "gamma")) { MaxWordDistance = 0, RequireOrdered = true }) == "1",
                      "without the option the break is a plain separator, as before");
            }
            try { Directory.Delete(root, true); } catch (IOException) { }
        }
    }
}
