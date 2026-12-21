using System;
using System.IO;
using SeforimSearch.Engine;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Scope keys (C ABI 44): a caller's own key is stored as is and the next
        /// plain line continues from it; the two index lookups.</summary>
        private static void ScopeKeysTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "scope-keys-" + Guid.NewGuid().ToString("N"));
            // the caller's own key is stored as is and the next plain line continues from it;
            // the two index lookups
            using (var index = SeforimIndex.Create(Path.Combine(root, "override")))
            {
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    w.Add(new LineDocument { LineId = 1, BookId = 1, Position = 0, Text = "<h1>a</h1>" });
                    w.Add(new LineDocument { LineId = 2, BookId = 1, Position = 1, Text = "body", ScopeKey = 77 });
                    w.Add(new LineDocument { LineId = 3, BookId = 1, Position = 2, Text = "body" });
                    w.Add(new LineDocument { LineId = 4, BookId = 1, Position = 3, Text = "<h2>b</h2>", ScopeKey = 77 });
                    w.Add(new LineDocument { LineId = 5, BookId = 9, Position = 4, Text = "note", SectionOf = 3 });
                    w.Commit();
                }
                index.Reload();
                Check(index.ScopeOf(1) == 1 && index.ScopeOf(2) == 77 && index.ScopeOf(3) == 77 && index.ScopeOf(4) == 77
                      && index.ScopeOf(5) == 77, "a caller's scope key is stored as is and continued");
                Check(index.ScopeOf(999) == null, "no such line: no scope key");
                Check(index.ScopeBefore(1, 1) == 1 && index.ScopeBefore(1, 100) == 77 && index.ScopeBefore(1, 0) == null
                      && index.ScopeBefore(2, 100) == null, "scope before a position");
            }
        }
    }
}
