using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>User indexes (issue #44): two indexes searched as one set with no library, a
        /// path-prefix filter inside one index and across both, stored (PDF pages) vs not stored
        /// (Word paragraphs) text, FM sidecars over both, and equality with one combined index.</summary>
        private static void UserSpaceIndexSetTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "user-indexes-" + Guid.NewGuid().ToString("N"));
            UserDocumentLine[] L(params string[] texts) =>
                texts.Select((t, i) => new UserDocumentLine(t, locator: i + 1)).ToArray();
            using var a = UserSpaceIndex.Create(Path.Combine(root, "a"));
            using var b = UserSpaceIndex.Create(Path.Combine(root, "b"));
            using var all = UserSpaceIndex.Create(Path.Combine(root, "all"));
            void Put(UserSpaceIndex[] targets, string path, bool store, params string[] texts)
            {
                foreach (var t in targets)
                {
                    var w = t.OpenWriter(50_000_000, 1);
                    w.PutDocument(path, "s1", L(texts), store);
                    w.Commit();
                    w.Dispose();
                }
            }
            Put(new[] { a, all }, @"D:\Torah\a.docx", false, "alpha beta gamma delta", "alpha alpha beta", "gamma only");
            Put(new[] { a, all }, @"D:\Torah\sub\b.pdf", true, "beta alpha", "delta epsilon zeta eta theta alpha");
            Put(new[] { b, all }, @"E:\Books\c.txt", true, "alpha", "beta beta beta alpha", "x y z", "alpha beta");
            Put(new[] { b, all }, @"E:\Books\d.txt", true, "gamma alpha beta delta delta");

            var set = new UserSpaceIndexSet(new[] { a, b });
            Check(set.Documents().Count == 4, "the set lists the documents of both indexes");
            Check(set.Documents().Any(d => d.Path == "D:/Torah/a.docx" && !d.Stored && d.Lines == 3), "path normalized, not stored");
            Check(UserSpaceIndex.NormalizePath(@"D:\Torah\a.docx") == "D:/Torah/a.docx", "NormalizePath");
            long idBase = UserSpaceIndex.IdBase;

            List<long> Hits(SeforimIndex index, SearchOptions o)
            {
                using var s = index.Search(o);
                return s.AllHits().Select(h => h.LineId).ToList();
            }

            // one search over the union equals one combined index: same lines
            foreach (var q in new[] { "alpha", "alpha beta", "*lpha", "gam*" })
            {
                var union = Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms(q)));
                var one = Hits(all.Index, new SearchOptions(FtsQuerySyntax.Terms(q)));
                Check(union.Count > 0, "union finds " + q);
                Check(union.OrderBy(x => x).SequenceEqual(one.OrderBy(x => x)), "union == combined index for " + q);
                Check(union.All(id => id >= idBase), "user line ids are in the user range");
            }
            // counts per document through the set
            Check(Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha"))).Count == 8, "8 lines hold alpha");

            // opt-in per-hit score: the set scores every hit as one combined index does; off, none
            foreach (var q in new[] { "alpha", "alpha beta", "*lpha" })
            {
                List<PlacedHit> Scored(SeforimIndex index, bool on)
                {
                    using var s = index.Search(new SearchOptions(FtsQuerySyntax.Terms(q)) { WithScores = on });
                    return s.AllHits().ToList();
                }
                var set1 = Scored(set.Index, true);
                var one1 = Scored(all.Index, true);
                Check(set1.Count > 0 && set1.All(h => h.Score.HasValue && h.Score.Value > 0), "scores present for " + q);
                Check(set1.Select(h => (h.LineId, h.Score)).SequenceEqual(one1.Select(h => (h.LineId, h.Score))),
                    "set scores == combined index scores for " + q);
                Check(Scored(set.Index, false).All(h => !h.Score.HasValue), "no scores when off");
                Check(Scored(set.Index, false).Select(h => h.LineId).SequenceEqual(set1.Select(h => h.LineId)), "order unchanged by the flag");
            }

            // path filter (the books under paths): across both indexes, inside one, whole segments, a file
            int N(params string[] prefixes) => Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha")) { Books = set.BooksUnder(prefixes) }).Count;
            Check(N(@"D:\Torah") == 4, "folder, backslashes");
            Check(N("D:/Torah/sub") == 2, "nested folder inside one index");
            Check(N("D:/Torah/sub/b.pdf") == 2, "one file");
            Check(N("D:/Tor") == 0, "whole segments only");
            Check(N("E:/Books", "D:/Torah/sub") == 6, "two folders over two indexes");

            // hits -> path + locator + line; stored text from the index, the rest from the host
            var hits = Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha")) { Books = set.BooksUnder(new[] { "D:/Torah/a.docx" }) });
            var src = set.LineSources(hits);
            Check(src.Count == 2 && src.All(s => s != null && s.Path == "D:/Torah/a.docx" && !s.Stored), "sources of a not-stored document");
            Check(src.Select(s => s!.Locator).OrderBy(x => x).SequenceEqual(new long[] { 1, 2 }), "locator = paragraph number");
            Check(set.LineTexts(hits).All(t => t == null), "a not-stored line has no engine text: the host reads it");
            var pdf = Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms("epsilon")));
            Check(set.LineTexts(pdf)[0] == "delta epsilon zeta eta theta alpha", "stored text");
            using (var session = set.Index.Search(new SearchOptions(FtsQuerySyntax.Terms("alpha beta")) { Books = set.BooksUnder(new[] { "D:/Torah/a.docx" }) }))
            {
                var h = session.AllHits().First();
                // the host's text (from FastDocView by locator) is located as a library line's would be
                var snippet = session.Locate(h.LineId == hits[0] ? "alpha beta gamma delta" : "alpha alpha beta");
                Check(snippet != null && snippet.Marks.Length > 0, "snippet located from the host's text");
            }

            // sources: the whole set, the lead alone
            Check(Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha")) { Sources = SearchSources.Peers }).Count == 8, "user sources");
            Check(Hits(set.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha")) { Sources = SearchSources.Own }).Count == 4, "lead alone");

            // FM sidecars over both indexes: leading-* through each sidecar equals the walk
            foreach (var u in new[] { a, b })
            {
                var w = u.OpenWriter(50_000_000, 1);
                w.MergeAndClose();
                Check(u.Index.BuildFmSidecar(), "FM sidecar built");
            }
            var set2 = new UserSpaceIndexSet(new[] { b, a });
            Check(Hits(set2.Index, new SearchOptions(FtsQuerySyntax.Terms("*lpha"))).Count == Hits(all.Index, new SearchOptions(FtsQuerySyntax.Terms("*lpha"))).Count,
                "FM expansion across indexes");

            // delete a document; the path filter follows
            var wd = a.OpenWriter(50_000_000, 1);
            Check(wd.DeleteDocuments(new[] { @"D:\Torah\sub\b.pdf", "none" }) == 1, "delete by path");
            wd.Commit();
            wd.Dispose();
            Check(set2.Documents().Count == 3, "documents after delete");

            // a user index attached to a library: one search over both, each side alone, a path filter
            using (var lib = SeforimIndex.Create(Path.Combine(root, "lib")))
            {
                using (var w = lib.OpenWriter(50_000_000, 1))
                {
                    w.Add(new LineDocument { LineId = 1, Position = 1, BookId = 1, Text = "alpha omega" });
                    w.Commit();
                }
                lib.Reload();
                UserSpaceIndex.AttachTo(lib, new[] { b });
                var alpha = FtsQuerySyntax.Terms("alpha");
                Check(Hits(lib, new SearchOptions(alpha)).Count == 5, "library + user index: one search");
                Check(Hits(lib, new SearchOptions(alpha) { Sources = SearchSources.Own }).Count == 1, "the library alone");
                Check(Hits(lib, new SearchOptions(alpha) { Sources = SearchSources.Peers }).Count == 4, "the user index alone");
                Check(Hits(lib, new SearchOptions(alpha) { Books = UserSpaceIndexSet.BooksUnder(new[] { b }, new[] { "E:/Books/d.txt" }) }).Count == 1,
                    "a path filter over a library");
                UserSpaceIndex.AttachTo(lib, Array.Empty<UserSpaceIndex>());
                Check(Hits(lib, new SearchOptions(alpha)).Count == 1, "detached");
            }

            // the same file in two indexes of a set is refused
            using var dup = UserSpaceIndex.Create(Path.Combine(root, "dup"));
            Put(new[] { dup }, "E:/Books/c.txt", true, "alpha");
            Check(Throws<SeforimEngineException>(() => new UserSpaceIndexSet(new[] { b, dup })), "a document in two indexes");

            // a user index of an older layout (a payload this registry does not read): the open names the
            // rebuild by its fixed prefix, OpenOrRebuild creates it fresh and empty
            string oldDir = Path.Combine(root, "old");
            using (var old = UserSpaceIndex.Create(oldDir))
            {
                var wo = old.Index.OpenWriter(50_000_000, 1);
                wo.Commit("\u0001se-user-docs:{}");
                wo.Dispose();
            }
            SeforimEngineException? needs = null;
            try { UserSpaceIndex.Open(oldDir).Dispose(); }
            catch (SeforimEngineException e) { needs = e; }
            Check(needs != null && needs.NeedsRebuild, "old layout: needs rebuild: " + needs?.Message);
            using (var fresh = UserSpaceIndex.OpenOrRebuild(oldDir, new IndexOptions(), out bool rebuilt))
            {
                Check(rebuilt && fresh.Documents().Count == 0, "old layout rebuilt empty");
                Put(new[] { fresh }, "c:/a.txt", true, "alpha");
            }
            using (var again = UserSpaceIndex.OpenOrRebuild(oldDir, new IndexOptions(), out bool rebuilt2))
                Check(!rebuilt2 && again.Documents().Count == 1, "a rebuilt index opens plainly");

            // lines with no registry in the host payload (the engine's own user documents before 3ff5dd2 kept
            // it in a payload section): a rebuild too, never an empty registry over the old lines
            string bareDir = Path.Combine(root, "bare");
            using (var bare = UserSpaceIndex.Create(bareDir))
            {
                var wb = bare.Index.OpenWriter(50_000_000, 1);
                wb.Add(new LineDocument { LineId = UserSpaceIndex.IdBase + 5, Position = UserSpaceIndex.IdBase + 5, BookId = UserSpaceIndex.IdBase, Text = "alpha" });
                wb.Commit();
                wb.Dispose();
            }
            needs = null;
            try { UserSpaceIndex.Open(bareDir).Dispose(); }
            catch (SeforimEngineException e) { needs = e; }
            Check(needs != null && needs.NeedsRebuild, "lines without a registry: needs rebuild: " + needs?.Message);
            using (var fresh = UserSpaceIndex.OpenOrRebuild(bareDir, new IndexOptions(), out bool rebuilt3))
                Check(rebuilt3 && fresh.Documents().Count == 0 && fresh.Index.GetInfo().NumLines == 0, "lines without a registry rebuilt empty");

            // a low-priority writer (background indexing) writes like any other
            string lowDir = Path.Combine(root, "low");
            using (var low = UserSpaceIndex.Create(lowDir))
            {
                using (var wl = low.OpenWriter(50_000_000, 1, lowPriority: true))
                {
                    wl.PutDocument("c:/low.txt", "s1", new[] { new UserDocumentLine("alpha") });
                    // locator runs (a run per paragraph, some shared): each line resolves to its own
                    var locators = new long[] { 10, 10, 20, 30, 30, 40, 50 };
                    // the host's references split runs too and are kept per run
                    var refs = new string?[] { null, "p10", null, "p30", "p30", null, null };
                    wl.PutDocument("c:/runs.txt", "s1", locators.Select((l, i) => new UserDocumentLine("alpha", l, reference: refs[i])).ToArray());
                    wl.Commit();
                }
                Check(low.Documents().Count == 2 && Hits(low.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha"))).Count == 8, "low-priority writer");
                var runs = low.LineSources(Hits(low.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha")))).Where(r => r!.Path == "c:/runs.txt").ToList();
                Check(runs.Count == 7 && runs.All(r => r!.Locator == new long[] { 10, 10, 20, 30, 30, 40, 50 }[r.Line]), "each line's locator from its run");
                Check(runs.All(r => r!.Reference == new string?[] { null, "p10", null, "p30", "p30", null, null }[r.Line]), "each line's reference from its run");
            }
            using (var reopened = UserSpaceIndex.Open(lowDir))
            {
                var runs = reopened.LineSources(Hits(reopened.Index, new SearchOptions(FtsQuerySyntax.Terms("alpha")))).Where(r => r!.Path == "c:/runs.txt").ToList();
                Check(runs.Count == 7 && runs.All(r => r!.Reference == new string?[] { null, "p10", null, "p30", "p30", null, null }[r.Line]), "references kept in the registry");
            }

            // same-section scopes come from the host rule: a new scope at each heading line
            // and wherever the host's section (a PDF page) changes, within one document
            using var sc = UserSpaceIndex.Create(Path.Combine(root, "scopes"));
            var ws = sc.OpenWriter(50_000_000, 1);
            UserDocumentLine[] Scoped(params (string Text, long? Section)[] lines)
            {
                var scopes = new DocumentSectionScopes();
                return lines.Select(l => new UserDocumentLine(l.Text, scopeKey: scopes.Next(l.Text, l.Section))).ToArray();
            }
            ws.PutDocument("c:/a.txt", "s", Scoped(("<h1>one</h1>", null), ("alpha", null), ("beta", null),
                ("<h2>two</h2>", null), ("gamma", null)));
            ws.PutDocument("c:/b.pdf", "s", Scoped(("delta", 1), ("epsilon", 1), ("zeta", 2)));
            // streamed in batches: the rule's state carries over from batch to batch
            var streamed = new DocumentSectionScopes();
            ws.BeginDocument("c:/c.pdf", "s");
            ws.AddDocumentLines(new[] { new UserDocumentLine("iota", scopeKey: streamed.Next("iota", 1)) });
            ws.AddDocumentLines(new[] { new UserDocumentLine("kappa", scopeKey: streamed.Next("kappa", 1)),
                new UserDocumentLine("lambda", scopeKey: streamed.Next("lambda", 2)) });
            ws.EndDocument();
            ws.Commit();
            ws.Dispose();
            int S(string q) => Hits(sc.Index, new SearchOptions(FtsQuerySyntax.Terms(q)) { SameSection = true }).Count;
            Check(S("alpha beta") > 0, "same section: alpha and beta under one heading");
            Check(S("alpha gamma") == 0, "same section: a heading opens a new scope");
            Check(S("delta epsilon") > 0, "same section: one PDF page");
            Check(S("epsilon zeta") == 0, "same section: a page change opens a new scope");
            Check(S("iota kappa") > 0, "same section: one page across two batches");
            Check(S("kappa lambda") == 0, "same section: a page change across batches");
            // a caller's own key is used as is: no key = each line its own scope
            using var raw = UserSpaceIndex.Create(Path.Combine(root, "scopes-raw"));
            var wr = raw.OpenWriter(50_000_000, 1);
            wr.PutDocument("c:/r.txt", "s", new[] { new UserDocumentLine("alpha"), new UserDocumentLine("beta"),
                new UserDocumentLine("gamma", scopeKey: 1), new UserDocumentLine("delta", scopeKey: 1) });
            wr.Commit();
            wr.Dispose();
            int R(string q) => Hits(raw.Index, new SearchOptions(FtsQuerySyntax.Terms(q)) { SameSection = true }).Count;
            Check(R("alpha beta") == 0, "no scope key: each line is a scope of its own");
            Check(R("beta delta") > 0, "the caller's scope keys are stored as given");

            // issue #55 item 208: a replaced document gets a new number, so the hits of a search opened before the
            // replace come back stale (no source, no text), never as the new version's lines; a fresh search finds it
            using var rp = UserSpaceIndex.Create(Path.Combine(root, "replace"));
            void PutOne(string stamp, params string[] texts)
            {
                var w = rp.OpenWriter(50_000_000, 1);
                w.PutDocument("c:/changing.txt", stamp, texts.Select(t => new UserDocumentLine(t)).ToArray());
                w.Commit();
                w.Dispose();
            }
            PutOne("s1", "omega one", "omega two");
            var before = Hits(rp.Index, new SearchOptions(FtsQuerySyntax.Terms("omega")));
            Check(before.Count == 2 && rp.LineSources(before).All(x => x != null), "before the replace: two current hits");
            var seen = new HashSet<long> { rp.Documents()[0].BookId };
            Check(seen.Contains(UserSpaceIndex.IdBase + 572756305057L), "the number of this path and stamp, the same in Dart (user_index_test.dart)");
            for (int round = 2; round <= 4; round++)
            {
                PutOne("s" + round, "psi one", "omega new", "omega newer");
                var stale = rp.LineSources(before);
                Check(stale.All(x => x == null) && before.All(id => UserSpaceIndex.IsStale(id, null)),
                    "round " + round + ": hits of the earlier search are stale");
                Check(rp.LineTexts(before).All(t => t == null), "round " + round + ": no text for a stale hit");
                Check(seen.Add(rp.Documents()[0].BookId), "round " + round + ": a new document number, never one used before");
                var fresh = Hits(rp.Index, new SearchOptions(FtsQuerySyntax.Terms("omega")));
                Check(fresh.Count == 2 && rp.LineTexts(fresh).SequenceEqual(new[] { "omega new", "omega newer" }),
                    "round " + round + ": a fresh search finds the new version");
                before = fresh;
            }
            // deleted and committed first, put again later (what a host does whose new text comes after): no less stale
            for (int round = 5; round <= 6; round++)
            {
                var w = rp.OpenWriter(50_000_000, 1);
                Check(w.DeleteDocuments(new[] { "c:/changing.txt" }) == 1, "round " + round + ": deleted");
                w.Commit();
                w.Dispose();
                PutOne("s" + round, "psi one", "omega new", "omega newer");
                Check(rp.LineSources(before).All(x => x == null) && rp.LineTexts(before).All(t => t == null),
                    "round " + round + ": hits from before the delete are stale");
                Check(seen.Add(rp.Documents()[0].BookId), "round " + round + ": a number not used before");
                before = Hits(rp.Index, new SearchOptions(FtsQuerySyntax.Terms("omega")));
                Check(before.Count == 2, "round " + round + ": a fresh search finds the new version");
            }
        }
    }
}
