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
            AttachPeersTest(lib, Path.Combine(Path.GetDirectoryName(lib)!, "peer"));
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

        /// <summary>A disposed peer is refused (issue #55 item 203: its freed pointer went to the engine) and
        /// the earlier set stays; a peer disposed after the attach is still searched.</summary>
        private static void AttachPeersTest(string lib, string peerDir)
        {
            using var index = SeforimIndex.OpenNoMerge(lib);
            var peer = SharedSeforimIndex.Create(peerDir);
            using (var w = peer.Index.OpenWriter(30_000_000, 1))
            {
                w.Add(new LineDocument { LineId = 100, Position = 100, BookId = 2, Text = "alpha" });
                w.Commit();
            }
            long Hits()
            {
                using var s = index.Search(new SearchOptions(FtsQuerySyntax.Terms("alpha")));
                return s.HitCount;
            }
            Check(Hits() == 10, "the index alone");
            index.AttachPeers(new[] { peer });
            Check(Hits() == 11, "the index and its peer");
            peer.Dispose();
            Check(Hits() == 11, "a peer disposed after the attach stays open in the index");
            var closed = SharedSeforimIndex.OpenNoMerge(peerDir);
            using var open = SharedSeforimIndex.OpenNoMerge(peerDir);
            closed.Dispose();
            try
            {
                index.AttachPeers(new[] { open, closed });
                Check(false, "a disposed peer throws");
            }
            catch (ObjectDisposedException) { }
            Check(Hits() == 11, "the earlier set stays after a refused attach");
            index.AttachPeers(Array.Empty<SharedSeforimIndex>());
            Check(Hits() == 10, "detached");
        }
    }
}
