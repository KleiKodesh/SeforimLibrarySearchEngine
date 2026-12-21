using System;
using System.IO;
using KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Scope keys (C ABI 44): the host's section rule (<see cref="SectionScopeKeys"/>),
        /// a caller's own key stored as is and the next plain line continuing from it; the two
        /// index lookups.</summary>
        private static void ScopeKeysTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "scope-keys-" + Guid.NewGuid().ToString("N"));
            // the caller's own key is stored as is and the next plain line continues from it;
            // the two index lookups
            using (var index = SeforimIndex.Create(Path.Combine(root, "override")))
            {
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    var rule = new SectionScopeKeys(w.ScopeOf, w.ScopeBefore);
                    void Add(LineDocument d, long? anchor = null)
                    {
                        d.ScopeKey = rule.Next(d.LineId, d.BookId, d.Position, d.Text, anchor, d.ScopeKey);
                        w.Add(d);
                        rule.Accept();
                    }
                    Add(new LineDocument { LineId = 1, BookId = 1, Position = 0, Text = "<h1>a</h1>" });
                    Add(new LineDocument { LineId = 2, BookId = 1, Position = 1, Text = "body", ScopeKey = 77 });
                    Add(new LineDocument { LineId = 3, BookId = 1, Position = 2, Text = "body" });
                    Add(new LineDocument { LineId = 4, BookId = 1, Position = 3, Text = "<h2>b</h2>", ScopeKey = 77 });
                    Add(new LineDocument { LineId = 5, BookId = 9, Position = 4, Text = "note" }, anchor: 3);
                    // no key: the engine stores the line as a scope of its own
                    w.Add(new LineDocument { LineId = 6, BookId = 3, Position = 5, Text = "plain" });
                    w.Commit();
                }
                index.Reload();
                Check(index.ScopeOf(1) == 1 && index.ScopeOf(2) == 77 && index.ScopeOf(3) == 77 && index.ScopeOf(4) == 77
                      && index.ScopeOf(5) == 77, "a caller's scope key is stored as is and continued");
                Check(index.ScopeOf(6) == 6, "no scope key: the line's own");
                // a new writer's rule continues from the last commit
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    var rule = new SectionScopeKeys(w.ScopeOf, w.ScopeBefore);
                    Check(rule.Next(7, 1, 10, "more", null) == 77, "the first line continues its book's committed scope");
                    rule.Accept();
                    Check(rule.Next(8, 9, 11, "note", 3) == 77, "a footnote takes its committed anchor's scope");
                }
                Check(index.ScopeOf(999) == null, "no such line: no scope key");
                Check(index.ScopeBefore(1, 1) == 1 && index.ScopeBefore(1, 100) == 77 && index.ScopeBefore(1, 0) == null
                      && index.ScopeBefore(2, 100) == null, "scope before a position");
            }
        }
    }
}
