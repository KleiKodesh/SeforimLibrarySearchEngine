using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using KitveiHakodesh.Search;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>The documents registry of a user index (issue #55 item 209). The mistake each part catches:
        /// size: a commit that writes every document again; kill: a registry that is ahead of or behind the lines
        /// after a process ended between the log and the index's commit; lost log: an index opened as empty over its
        /// old lines; old form: documents forgotten when a payload written before the log is opened; growth: a log
        /// that is never written anew, or loses a document when it is; second handle: a writer that commits over
        /// another handle's documents; pool: numbers kept after a rollback or a replace.</summary>
        private static void UserRegistryTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "user-registry-" + Guid.NewGuid().ToString("N"));
            UserDocumentLine[] One(string text) => new[] { new UserDocumentLine(text, 1) };
            string[] Logs(string d) => Directory.GetFiles(d, "documents-*.log");
            string Paths(UserSpaceIndex ix) => string.Join(" ", ix.Documents().Select(d => d.Path + "=" + d.Stamp).OrderBy(x => x, StringComparer.Ordinal));
            int Hits(UserSpaceIndex ix, string q)
            {
                using var s = ix.Index.Search(new SearchOptions(FtsQuerySyntax.Terms(q)));
                var ids = s.AllHits().Select(h => h.LineId).ToList();
                Check(ix.LineSources(ids).All(x => x != null), "every line found has its document: " + q);
                return ids.Count;
            }
            void Put(UserSpaceIndex ix, string path, string stamp, string text)
            {
                using var w = ix.OpenWriter(50_000_000, 1);
                w.PutDocument(path, stamp, One(text));
                w.Commit();
            }
            void Copy(string from, string to)
            {
                Directory.CreateDirectory(to);
                foreach (string f in Directory.GetFiles(from)) File.Copy(f, Path.Combine(to, Path.GetFileName(f)), true);
            }
            bool NeedsRebuild(string d)
            {
                try { UserSpaceIndex.Open(d).Dispose(); }
                catch (SeforimEngineException e) { return e.NeedsRebuild; }
                return false;
            }

            // size: what a commit of one document writes beside its lines' segment (the log's new bytes, and the
            // meta.json that holds the payload), in an index of 200 and of 20,000 documents
            long CommitOfOne(int documents)
            {
                string d = Path.Combine(root, "size-" + documents.ToString(CultureInfo.InvariantCulture));
                using var ix = UserSpaceIndex.Create(d);
                using (var w = ix.OpenWriter(50_000_000, 1))
                {
                    for (int i = 0; i < documents; i++) w.PutDocument("c:/books/" + i.ToString("D5", CultureInfo.InvariantCulture) + ".txt", "s1", One("alpha"));
                    w.Commit();
                }
                string log = Logs(d).Single();
                long before = new FileInfo(log).Length;
                Put(ix, "c:/books/00007.txt", "s2", "beta");
                Check(Logs(d).Single() == log, documents + " documents: the log is added to, not written anew");
                Check(ix.Documents().Count == documents && Hits(ix, "beta") == 1, documents + " documents: the one is replaced");
                return new FileInfo(log).Length - before + new FileInfo(Path.Combine(d, "meta.json")).Length;
            }
            long few = CommitOfOne(200), many = CommitOfOne(20_000);
            Check(many < few + 8192, $"a commit of one document writes {few} bytes among 200 documents, {many} among 20,000");

            // kill between the log's flush and the index's commit: the log of the second commit beside the index of
            // the first, whole and cut inside its last line
            string kill = Path.Combine(root, "kill");
            using (var ix = UserSpaceIndex.Create(kill))
            {
                Put(ix, "c:/a.txt", "s1", "alpha");
                Put(ix, "c:/b.txt", "s1", "alpha");
            }
            string first = Path.Combine(root, "kill-first");
            Copy(kill, first);
            using (var ix = UserSpaceIndex.Open(kill))
            {
                using var w = ix.OpenWriter(50_000_000, 1);
                w.PutDocument("c:/a.txt", "s2", One("beta"));
                w.DeleteDocuments(new[] { "c:/b.txt" });
                w.PutDocument("c:/c.txt", "s1", One("beta"));
                w.Commit();
            }
            string killLog = Logs(kill).Single(), logName = Path.GetFileName(killLog);
            Check(new FileInfo(killLog).Length > new FileInfo(Path.Combine(first, logName)).Length, "the second commit added to the same log");
            foreach (int cut in new[] { 0, 5 })
            {
                string d = Path.Combine(root, "kill-" + cut.ToString(CultureInfo.InvariantCulture));
                Copy(first, d);
                File.Copy(killLog, Path.Combine(d, logName), true);
                using (var f = new FileStream(Path.Combine(d, logName), FileMode.Open)) f.SetLength(f.Length - cut);
                // a new log whose commit did not land
                File.WriteAllText(Path.Combine(d, "documents-left.log"), "{\"path\":");
                using (var ix = UserSpaceIndex.Open(d))
                {
                    Check(Paths(ix) == "c:/a.txt=s1 c:/b.txt=s1", "killed before the commit: the last commit's documents, " + Paths(ix));
                    Check(Hits(ix, "alpha") == 2 && Hits(ix, "beta") == 0, "killed before the commit: the last commit's lines");
                    Put(ix, "c:/d.txt", "s1", "gamma");
                    Check(Logs(d).Length == 1, "a log no commit names is deleted");
                }
                using (var ix = UserSpaceIndex.Open(d))
                    Check(Paths(ix) == "c:/a.txt=s1 c:/b.txt=s1 c:/d.txt=s1" && Hits(ix, "gamma") == 1, "the next commit goes on from there, " + Paths(ix));
            }

            // lost log: shorter than the commit says, or not there
            string shorter = Path.Combine(root, "shorter"), gone = Path.Combine(root, "gone");
            Copy(kill, shorter);
            File.Copy(Path.Combine(first, logName), Path.Combine(shorter, logName), true);
            Check(NeedsRebuild(shorter), "a log shorter than its commit: needs rebuild");
            Copy(kill, gone);
            File.Delete(Path.Combine(gone, logName));
            Check(NeedsRebuild(gone), "a missing log: needs rebuild");

            // a commit that failed (the log cannot be written): the next one keeps every document
            using (var ix = UserSpaceIndex.Open(first))
            {
                using (var w = ix.OpenWriter(50_000_000, 1))
                {
                    w.PutDocument("c:/e.txt", "s1", One("delta"));
                    File.Delete(Path.Combine(first, logName));
                    Check(Throws<FileNotFoundException>(() => w.Commit()), "the commit fails");
                    Check(ix.Documents().Count == 2, "a failed commit changes no document");
                    w.Commit();
                }
                Check(ix.Documents().Count == 3, "the commit after it lands");
            }
            using (var ix = UserSpaceIndex.Open(first))
                Check(Paths(ix) == "c:/a.txt=s1 c:/b.txt=s1 c:/e.txt=s1" && Hits(ix, "delta") == 1, "a commit after a failed one: " + Paths(ix));

            // old form: every document inside the payload; the first writer moves them to the log
            string oldForm = Path.Combine(root, "old-form");
            string was;
            using (var ix = UserSpaceIndex.Create(oldForm))
            {
                using (var w = ix.OpenWriter(50_000_000, 1))
                {
                    w.PutDocument("c:/a.txt", "s1", new[] { new UserDocumentLine("alpha", 7, reference: "p7"), new UserDocumentLine("alpha", 9) });
                    w.PutDocument("c:/b.txt", "s1", One("alpha"), storeText: false);
                    w.Commit();
                }
                was = Paths(ix);
                string json = "{\"docs\":{" + string.Join(",", ix.Documents().Select(d =>
                    "\"" + d.Path + "\":{\"stored\":" + (d.Stored ? "true" : "false") + ",\"no\":" + ((d.BookId - UserSpaceIndex.IdBase)).ToString(CultureInfo.InvariantCulture)
                    + ",\"stamp\":\"" + d.Stamp + "\",\"lines\":" + d.Lines.ToString(CultureInfo.InvariantCulture)
                    + ",\"loc\":" + (d.Lines == 2 ? "[[0,7,\"p7\"],[1,9]]" : "[[0,1]]") + "}")) + "}}";
                using var raw = ix.Index.OpenWriter(50_000_000, 1);
                raw.Commit(json);
            }
            foreach (string f in Logs(oldForm)) File.Delete(f);
            for (int open = 0; open < 3; open++)
                using (var ix = UserSpaceIndex.Open(oldForm))
                {
                    Check(Paths(ix) == was && Hits(ix, "alpha") == 3, "open " + open + ": the documents of the old form");
                    var a = ix.Documents().Single(d => d.Path == "c:/a.txt");
                    long line = UserSpaceIndex.IdBase + ((a.BookId - UserSpaceIndex.IdBase) << UserSpaceIndex.LineBits);
                    var src = ix.LineSources(new[] { line, line + 1 });
                    Check(src[0]!.Locator == 7 && src[0]!.Reference == "p7" && src[1]!.Locator == 9 && src[1]!.Reference == null, "open " + open + ": the locators of the old form");
                    Check(ix.Index.GetInfo().Payload!.StartsWith("{\"docs\"", StringComparison.Ordinal) == (open < 2), "open " + open + ": moved by the first writer only");
                    if (open == 1) ix.OpenWriter(50_000_000, 1).Dispose();
                }

            // growth: one document replaced again and again, its registry entry large (a reference per line)
            string growth = Path.Combine(root, "growth");
            using (var ix = UserSpaceIndex.Create(growth))
            {
                Put(ix, "c:/kept.txt", "s1", "alpha");
                long entry = 0, largest = 0;
                var names = new HashSet<string>();
                for (int round = 0; round < 30; round++)
                {
                    using var w = ix.OpenWriter(50_000_000, 1);
                    w.PutDocument("c:/changing.txt", "s" + round, Enumerable.Range(0, 500).Select(i =>
                        new UserDocumentLine("beta", i, reference: "chapter " + i + ", page " + round)).ToArray(), storeText: false);
                    w.Commit();
                    string named = Logs(growth).OrderByDescending(File.GetLastWriteTimeUtc).First(f => ix.Index.GetInfo().Payload!.Contains(Path.GetFileName(f)));
                    names.Add(named);
                    if (round == 0) entry = new FileInfo(named).Length;
                    largest = Math.Max(largest, new FileInfo(named).Length);
                }
                Check(names.Count > 1 && names.Count < 15, "the log is written anew, not at every commit: " + names.Count);
                Check(largest <= 3 * entry + Registry.SlackBytes, $"the log stays near its documents: {largest} bytes, one entry {entry}");
            }
            using (var ix = UserSpaceIndex.Open(growth))
                Check(Paths(ix) == "c:/changing.txt=s29 c:/kept.txt=s1" && Hits(ix, "beta") == 500 && Hits(ix, "alpha") == 1, "documents after the log was written anew: " + Paths(ix));

            // a second handle on the directory: its writer goes on from the first one's commit
            string shared = Path.Combine(root, "shared");
            using (var one = UserSpaceIndex.Create(shared))
            {
                Put(one, "c:/a.txt", "s1", "alpha");
                using var two = UserSpaceIndex.Open(shared);
                Put(one, "c:/b.txt", "s1", "alpha");
                Put(two, "c:/c.txt", "s1", "alpha");
                Check(Paths(two) == "c:/a.txt=s1 c:/b.txt=s1 c:/c.txt=s1", "the second handle keeps the first one's document: " + Paths(two));
                one.Reload();
                Check(Paths(one) == Paths(two) && Hits(one, "alpha") == 3, "the first handle after a reload: " + Paths(one));
            }

            // pool: a number is held by a committed or queued document only
            using (var ix = UserSpaceIndex.Create(Path.Combine(root, "pool")))
            {
                bool Held(long book) => DocumentNumberPool.Taken(book - UserSpaceIndex.IdBase, "another path");
                using var w = ix.OpenWriter(50_000_000, 1);
                long s1 = w.PutDocument("c:/p.txt", "s1", One("alpha"));
                Check(Held(s1), "a queued document holds its number");
                w.Rollback();
                Check(!Held(s1), "a rolled back one does not");
                Check(w.PutDocument("c:/p.txt", "s1", One("alpha")) == s1, "the number is free again");
                w.Commit();
                long s2 = w.PutDocument("c:/p.txt", "s2", One("alpha"));
                Check(Held(s1) && Held(s2), "until the commit both versions hold theirs");
                w.Rollback();
                Check(Held(s1) && !Held(s2) && ix.Documents().Single().BookId == s1, "rolled back: the committed version alone");
                s2 = w.PutDocument("c:/p.txt", "s2", One("alpha"));
                w.Commit();
                Check(!Held(s1) && Held(s2) && ix.Documents().Single().BookId == s2, "committed: the new version alone");
                w.DeleteDocuments(new[] { "c:/p.txt" });
                w.Commit();
                Check(!Held(s2) && ix.Documents().Count == 0, "deleted: none");
            }
        }
    }
}
