using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using System;
using System.IO;
using System.Linq;
using KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Refresh (C ABI 41): lines are searchable before the first commit, nothing is
        /// committed by it, a rollback and a writer closed without a commit leave the last commit,
        /// a per-book update shows as its commit will, and a user index refuses it.</summary>
        private static void RefreshTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "refresh-" + Guid.NewGuid().ToString("N"));
            LineDocument L(long id, long book, string text) =>
                new LineDocument { LineId = id, Position = id, BookId = book, Text = text };

            using (var index = SeforimIndex.Create(Path.Combine(root, "lib")))
            {
                int Hits(string q)
                {
                    using var s = index.Search(new SearchOptions(FtsQuerySyntax.Terms(q)));
                    return s.AllHits().Count();
                }

                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    w.Refresh();   // nothing queued
                    Check(index.NumLines == 0, "an empty refresh shows nothing");
                    w.Add(L(1, 1, "alpha beta"));
                    w.Add(L(2, 1, "gamma"));
                    Check(Hits("alpha") == 0, "queued lines are not searchable before a refresh");
                    w.Refresh();
                    Check(index.NumLines == 2, "refresh: 2 lines before the first commit, got " + index.NumLines);
                    Check(Hits("alpha") == 1 && Hits("alpha beta") == 1 && Hits("gam*") == 1, "refresh: searches find the lines");
                    Check(index.GetInfo().Payload == null, "refresh commits nothing (no payload)");
                    index.Reload();
                    Check(Hits("alpha") == 1, "a reload keeps the refreshed view");

                    w.Add(L(3, 2, "alpha"));
                    w.Refresh();
                    Check(Hits("alpha") == 2, "a second refresh adds to the view");
                    w.Commit("p1");
                    Check(Hits("alpha") == 2 && index.NumLines == 3, "the commit publishes what the refresh showed");
                    Check(index.GetInfo().Payload == "p1", "payload of the commit");

                    // rollback: the refreshed lines go, the commit stays
                    w.Add(L(4, 2, "alpha"));
                    w.Refresh();
                    Check(Hits("alpha") == 3, "refresh after a commit");
                    w.Rollback();
                    Check(Hits("alpha") == 2 && index.NumLines == 3, "rollback leaves the last commit");

                    // a per-book update, refreshed: old lines gone, new lines there
                    w.DeleteBook(1);
                    w.Refresh();
                    Check(index.NumLines == 1 && Hits("gamma") == 0, "a refreshed delete hides the book's lines");
                    w.Add(L(1, 1, "alpha new"));
                    w.Refresh();
                    Check(Hits("alpha") == 2 && Hits("new") == 1 && Hits("beta") == 0, "a refreshed book update");
                    // closed without a commit: the update never happened
                }
                Check(index.NumLines == 3, "a writer closed without a commit leaves the last commit, got " + index.NumLines);
                Check(Hits("beta") == 1 && Hits("new") == 0, "the old book is back");
            }

            // on disk: only the commit
            using (var index = SeforimIndex.Open(Path.Combine(root, "lib")))
            {
                Check(index.NumLines == 3, "reopened: the committed lines only");
                Check(index.GetInfo().Payload == "p1", "reopened: the committed payload");
            }

            // a user index publishes its documents at the commit: refresh is refused
            using (var user = UserSpaceIndex.Create(Path.Combine(root, "user")))
            using (var w = user.Index.OpenWriter(50_000_000, 1))
            {
                string? message = null;
                try { w.Refresh(); }
                catch (SeforimEngineException e) { message = e.Message; }
                Check(message != null && message.Contains("refresh is refused"), "refresh on a user index is refused (its rules): " + message);
                w.Commit();
            }
        }
    }
}
