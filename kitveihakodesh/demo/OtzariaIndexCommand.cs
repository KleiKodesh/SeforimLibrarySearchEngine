using System;
using System.IO;
using System.Text;
using System.Threading;
using KitveiHakodesh.Search;
using KitveiHakodesh.SeforimDbReading.OtzariaIndex;

namespace SeforimSearch.Demo
{
    /// <summary>
    /// Kitvei HaKodesh on Otzaria's index (an index in Otzaria's format, shared by both programs):
    ///   otzaria-feed --db seforim.db --out file [--max-books N]
    ///       the documents a full build feeds, in the line format of the Dart demo's bin/otzaria_feed.dart
    ///       (the parity check, dev/otzaria-shared-index/check.py)
    ///   otzaria-build --db seforim.db --index dir [--max-books N] [--always] [--signals dir]
    ///       builds when the folder needs it (under its update lock, waiting for another program); prints
    ///       "built" or "kept". --always: build whatever the folder holds. --signals: the two-process check's
    ///       handshake (writes "waiting" when it has to wait, "locked" when it holds the lock; then waits for
    ///       "go" before building)
    ///   otzaria-ensure --db seforim.db --index dir [--signals dir]
    ///       Otzaria's start-up step (Dart SeforimIndexBuilder.ensure): a build when needed, else the per-book
    ///       update of the changed books, under the folder's update lock; prints "built", "updated" or "kept" and
    ///       the update's report. --signals: writes "locked" once it holds the lock, then waits for "go" and
    ///       runs under that hold
    ///   otzaria-needs-build --index dir      prints true / false
    ///   otzaria-locate --db seforim.db       prints Otzaria's library index folder for it, or nothing
    /// </summary>
    internal static class OtzariaIndexCommand
    {
        public static int Run(string command, string[] args)
        {
            switch (command)
            {
                case "otzaria-feed": return Feed(args);
                case "otzaria-build": return Build(args);
                case "otzaria-ensure": return Ensure(args);
                case "otzaria-needs-build":
                    Console.WriteLine(OtzariaIndexFormat.NeedsBuild(Need(args, "--index")) ? "true" : "false");
                    return 0;
                case "otzaria-locate":
                    Console.WriteLine(OtzariaIndexLocation.FindLibraryIndex(Need(args, "--db")) ?? "");
                    return 0;
                default: return -1;
            }
        }

        private static string Need(string[] args, string name) =>
            Program.OptionOf(args, name) ?? throw new ArgumentException(name + " is required");

        private static int Feed(string[] args)
        {
            int maxBooks = int.TryParse(Program.OptionOf(args, "--max-books"), out int m) ? m : 0;
            using var db = new OtzariaSeforimSource(Need(args, "--db"));
            db.CheckNoteIds();
            using var w = new StreamWriter(Need(args, "--out"), false, new UTF8Encoding(false)) { NewLine = "\n" };
            w.WriteLine("fingerprint\t" + db.Fingerprint() + "\tnotes\t" + (db.HasNotes ? 1 : 0));
            long lines = 0;
            foreach (var d in OtzariaIndexBuilder.BuildFeed(db, maxBooks))
            {
                lines++;
                w.WriteLine(d.LineId + "\t" + d.Position + "\t" + d.BookId + "\t" + d.ScopeKey + "\t" + (d.NoCross ? 1 : 0) + "\t"
                    + Convert.ToBase64String(Encoding.UTF8.GetBytes(d.IndexedText)));
            }
            w.WriteLine("lines\t" + lines);
            return 0;
        }

        private static int Build(string[] args)
        {
            string db = Need(args, "--db"), index = Need(args, "--index");
            int maxBooks = int.TryParse(Program.OptionOf(args, "--max-books"), out int m) ? m : 0;
            string? signals = Program.OptionOf(args, "--signals");
            var progress = new Progress(signals);
            if (signals == null)
            {
                bool built = Array.IndexOf(args, "--always") >= 0
                    ? Always(db, index, progress, maxBooks)
                    : OtzariaIndexBuilder.BuildIfNeeded(db, index, progress, default, OtzariaIndexBuilder.DefaultLockOwner, maxBooks);
                Console.WriteLine(built ? "built" : "kept");
                return 0;
            }
            // the two-process check: hold the folder first, signal, then build on "go"
            using (OtzariaIndexBuilder.TakeUpdateLockWaiting(index, OtzariaIndexBuilder.DefaultLockOwner, default,
                       _ => File.WriteAllText(Path.Combine(signals, "waiting"), "1")))
            {
                File.WriteAllText(Path.Combine(signals, "locked"), "1");
                var deadline = DateTime.UtcNow.AddMinutes(3);
                while (!File.Exists(Path.Combine(signals, "go")) && DateTime.UtcNow < deadline) Thread.Sleep(50);
                bool built = OtzariaIndexBuilder.BuildIfNeeded(db, index, progress, default, OtzariaIndexBuilder.DefaultLockOwner, maxBooks);
                Console.WriteLine(built ? "built" : "kept");
            }
            return 0;
        }

        private static int Ensure(string[] args)
        {
            string db = Need(args, "--db"), index = Need(args, "--index");
            string? signals = Program.OptionOf(args, "--signals");
            var progress = new Progress(signals);
            OtzariaEnsureResult result;
            if (signals == null)
            {
                result = OtzariaIndexBuilder.Ensure(db, index, progress, default, OtzariaIndexBuilder.DefaultLockOwner, Console.Error.WriteLine);
            }
            else
            {
                // hold the folder first, signal, then run on "go" under the same hold
                using (OtzariaIndexBuilder.TakeUpdateLockWaiting(index, OtzariaIndexBuilder.DefaultLockOwner))
                {
                    File.WriteAllText(Path.Combine(signals, "locked"), "1");
                    var deadline = DateTime.UtcNow.AddMinutes(3);
                    while (!File.Exists(Path.Combine(signals, "go")) && DateTime.UtcNow < deadline) Thread.Sleep(50);
                    result = OtzariaIndexBuilder.EnsureLocked(db, index, progress, default, Console.Error.WriteLine);
                }
            }
            Console.WriteLine(result.Outcome.ToString().ToLowerInvariant());
            if (result.Update != null) Console.WriteLine(result.Update.ToString());
            return 0;
        }

        private static bool Always(string db, string index, IProgress<OtzariaBuildProgress> progress, int maxBooks)
        {
            OtzariaIndexBuilder.Build(db, index, progress, default, OtzariaIndexBuilder.DefaultLockOwner, maxBooks);
            return true;
        }

        private sealed class Progress : IProgress<OtzariaBuildProgress>
        {
            private readonly string? _signals;
            public Progress(string? signals) { _signals = signals; }
            public void Report(OtzariaBuildProgress p)
            {
                Console.Error.WriteLine("progress: " + p);
                if (_signals != null && p.Stage == "waiting") File.WriteAllText(Path.Combine(_signals, "waiting"), "1");
            }
        }
    }
}
