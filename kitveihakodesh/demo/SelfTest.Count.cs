using System;
using System.IO;
using System.Linq;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>C ABI 86 (issue #50): <see cref="SeforimIndex.Count"/> equals a search's exact
        /// counts without its hits; <see cref="SeforimIndex.FirstValues"/> reads a column per line;
        /// the new options change nothing unless set.</summary>
        private static void CountAndOptionsTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "count-" + Guid.NewGuid().ToString("N"));
            using var index = SeforimIndex.Create(root);
            using (var w = index.OpenWriter(50_000_000, 1))
            {
                w.Add(new LineDocument { LineId = 1, Position = 0, BookId = 1, Text = "alpha beta" });
                w.Add(new LineDocument { LineId = 2, Position = 1, BookId = 2, Text = "alpha gamma beta" });
                w.Add(new LineDocument { LineId = 3, Position = 2, BookId = 2, Text = "alpha" });
                w.Add(new LineDocument { LineId = 4, Position = 3, BookId = 3, Text = "delta" });
                w.Commit();
            }
            foreach (string q in new[] { "alpha", "alpha beta", "\"alpha beta\"", "alph*", "alpha -gamma" })
            {
                var o = new SearchOptions(FtsQuerySyntax.Terms(q));
                var c = index.Count(o);
                using var s = index.Search(o);
                var want = s.GetCounts();
                Check(c.Exact && !c.Truncated && !c.Declined, "count exact: " + q);
                Check(c.Total == want.Total, $"count total {c.Total} = {want.Total}: {q}");
                Check(c.ByBook.Count == want.ByBook.Count && c.ByBook.All(kv => want.ByBook.TryGetValue(kv.Key, out long n) && n == kv.Value),
                      "count by book: " + q);
            }
            var inBook = new SearchOptions(FtsQuerySyntax.Terms("alpha")) { Books = new System.Collections.Generic.List<long> { 2 } };
            Check(index.Count(inBook).Total == 2, "count with a book filter");
            bool threw = false;
            using (var cts = new System.Threading.CancellationTokenSource())
            {
                cts.Cancel();
                try { index.Count(inBook, cts.Token); } catch (OperationCanceledException) { threw = true; }
            }
            Check(threw, "a cancelled count throws");
            var books = index.FirstValues("book_id", new long[] { 2, 4, 99 });
            Check(books.SequenceEqual(new long[] { 2, 3, 0 }), "first values: " + string.Join(",", books));
            Check(index.FirstValues("book_id", Array.Empty<long>()).Length == 0, "first values of no line");
            // the options: off by default, results the same; on, the wire carries them
            var plain = new SearchOptions(FtsQuerySyntax.Terms("alpha"));
            var on = new SearchOptions(FtsQuerySyntax.Terms("alpha"))
            {
                Books = new System.Collections.Generic.List<long> { 2 }, CapInScope = true, DivineNameSpellings = false, OtzariaRelevance = true,
            };
            using (var a = index.Search(new SearchOptions(FtsQuerySyntax.Terms("alpha")) { Books = new System.Collections.Generic.List<long> { 2 } }))
            using (var b = index.Search(on))
                Check(a.AllHits().Select(h => h.LineId).SequenceEqual(b.AllHits().Select(h => h.LineId)), "options on: same hits here");
            if (NativeAbi.MessagePackEnabled) return; // the wire checks read JSON
            string wire = System.Text.Encoding.UTF8.GetString(on.ToWire());
            Check(wire.Contains("\"cap_in_scope\":true") && wire.Contains("\"divine_name_spellings\":false")
                  && wire.Contains("\"otzaria_relevance\":true"), "options on the wire");
            string plainWire = System.Text.Encoding.UTF8.GetString(plain.ToWire());
            Check(!plainWire.Contains("cap_in_scope") && !plainWire.Contains("divine_name") && !plainWire.Contains("otzaria_relevance")
                  && !plainWire.Contains("alternatives_as_phrases"), "options off: not sent");
        }
    }
}
