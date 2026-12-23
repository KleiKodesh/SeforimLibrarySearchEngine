using System;
using System.IO;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>The index lifecycle calls (ABI 83): a writer's close that waits for its merges, the
        /// no-merge open (plain and shareable), the engine's index format number, the search thread limit.</summary>
        private static void IndexLifecycleTest(string unusedDb, string dir)
        {
            string lib = Path.Combine(dir, "lifecycle-" + Guid.NewGuid().ToString("N"), "lib");
            using (var index = SeforimIndex.Create(lib))
            {
                var w = index.OpenWriter(30_000_000, 1);
                for (int i = 0; i < 10; i++)
                {
                    w.Add(new LineDocument { LineId = i, Position = i, BookId = 1, Text = "alpha" });
                    w.Commit();
                }
                w.CloseAndWait();
                w.CloseAndWait(); // closed: a no-op
                w.Dispose();
            }
            using (var index = SeforimIndex.OpenNoMerge(lib))
            {
                Check(!index.BackgroundMergeRunning, "a no-merge open restarts no merge");
                using (var w = index.OpenWriter(30_000_000, 1))
                {
                    for (int i = 10; i < 20; i++)
                    {
                        w.Add(new LineDocument { LineId = i, Position = i, BookId = 1, Text = "beta" });
                        w.Commit();
                    }
                    w.CloseAndWait();
                }
                Check(index.NumLines == 20, "every commit is in");
                // closed searches are freed off the caller's thread; disposing the index waits for
                // them, so the folder is deleted below at once
                for (int i = 0; i < 10; i++)
                {
                    using var s = i % 2 == 0
                        ? index.SearchStreaming(new SearchOptions(FtsQuerySyntax.Terms("alpha")))
                        : index.Search(new SearchOptions(FtsQuerySyntax.Terms("beta")));
                    s.Pull(5);
                    Check(s.HitCount >= 5, "a search before its index closes");
                }
            }
            using (var shared = SharedSeforimIndex.OpenNoMerge(lib)) { }
            Directory.Delete(Path.GetDirectoryName(lib)!, true);
            Check("tantivy" + SeforimIndex.EngineIndexFormat == LineIndexAdapter.IndexFormatVersion,
                  "the engine's index format is the host's format name");
            SeforimIndex.SetSearchThreads(0);
            try
            {
                SeforimIndex.SetSearchThreads(-1);
                Check(false, "a negative thread count throws");
            }
            catch (ArgumentOutOfRangeException) { }
        }
    }
}
