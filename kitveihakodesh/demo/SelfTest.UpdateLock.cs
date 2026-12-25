using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;
using KitveiHakodesh.SeforimDbReading.FullTextSearch;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary><c>lock-hold dir readyFile</c>: the other process of <see cref="TwoProcessesTest"/>.
        /// Takes the update lock of <c>dir</c>, writes <c>readyFile</c>, then commits one line through
        /// its own writer and waits until it is killed.</summary>
        public static int LockHold(string[] args)
        {
            string dir = args[1], ready = args[2];
            using var index = SeforimIndex.Open(dir);
            using var hold = UpdateLock.Take(dir, "selftest child");
            using (var w = index.OpenWriter(50_000_000, 1))
            {
                w.Add(new LineDocument { LineId = 100, Position = 100, BookId = 2, Text = "delta" });
                w.Commit();
            }
            File.WriteAllText(ready, "1");
            while (true) Thread.Sleep(1000);
        }

        /// <summary>Two processes on one index (ABI 70): the update lock is busy in this process while
        /// the other holds it (with its owner), and free once that process is gone; the other process's
        /// commit shows after <see cref="SeforimIndex.ReloadIfChanged"/>; a read-only open refuses a writer.</summary>
        private static void TwoProcessesTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "two-processes-" + Guid.NewGuid().ToString("N"));
            string lib = Path.Combine(root, "lib");
            int Hits(SeforimIndex index, string q)
            {
                using var s = index.Search(new SearchOptions(FtsQuerySyntax.Terms(q)));
                return s.AllHits().Count();
            }
            using (var index = SeforimIndex.Create(lib))
            using (var w = index.OpenWriter(50_000_000, 1))
            {
                w.Add(new LineDocument { LineId = 1, Position = 1, BookId = 1, Text = "alpha" });
                w.Commit();
            }
            using var reader = SeforimIndex.Open(lib);
            Check(!reader.Changed && !reader.ReloadIfChanged(), "nothing changed yet");
            Check(UpdateLock.Owner(lib) == null, "the lock is free");

            string ready = Path.Combine(root, "ready");
            // this demo again (net48 and net10: the apphost, or dotnet with the demo's dll)
            string self = Process.GetCurrentProcess().MainModule!.FileName!;
            string Quote(string s) => "\"" + s + "\"";
            string arguments = "lock-hold " + Quote(lib) + " " + Quote(ready);
            if (Path.GetFileNameWithoutExtension(self).Equals("dotnet", StringComparison.OrdinalIgnoreCase))
                arguments = Quote(typeof(SelfTest).Assembly.Location) + " " + arguments;
            var start = new ProcessStartInfo(self, arguments) { UseShellExecute = false };
            using var child = Process.Start(start)!;
            try
            {
                var waited = Stopwatch.StartNew();
                while (!File.Exists(ready))
                {
                    Check(!child.HasExited, "the child process ended early (exit " + (child.HasExited ? child.ExitCode : 0) + ")");
                    Check(waited.Elapsed < TimeSpan.FromSeconds(60), "the child process never took the lock");
                    Thread.Sleep(20);
                }
                var owner = UpdateLock.Owner(lib);
                Check(owner != null && owner.Pid == child.Id && !owner.Here && owner.Host == "selftest child"
                      && owner.Phase == "writing", "the owner names the child");
                try
                {
                    using (UpdateLock.Take(lib, "selftest")) { }
                    Check(false, "the lock must be busy while the child holds it");
                }
                catch (SeforimEngineException e) when (e.IsBusy) { }
                try
                {
                    using (reader.OpenWriter(50_000_000, 1)) { }
                    Check(false, "a writer must be busy while the child holds the lock");
                }
                catch (SeforimEngineException e) when (e.IsBusy) { }

                // the child's commit: seen after a reload when changed
                Check(Hits(reader, "delta") == 0, "the old snapshot until the reload");
                Check(reader.Changed, "the child's commit is a change");
                Check(reader.ReloadIfChanged(), "reloaded");
                Check(!reader.ReloadIfChanged(), "nothing more to reload");
                Check(Hits(reader, "delta") == 1 && Hits(reader, "alpha") == 1, "the child's line after the reload");
            }
            finally
            {
                if (!child.HasExited) child.Kill();
                child.WaitForExit();
            }
            // the OS frees a dead process's lock (Windows: shortly after it ends)
            var free = Stopwatch.StartNew();
            while (true)
            {
                try
                {
                    using var mine = UpdateLock.Take(lib, "selftest");
                    var me = UpdateLock.Owner(lib);
                    Check(me != null && me.Here && me.Host == "selftest", "the owner is this process");
                    break;
                }
                catch (SeforimEngineException e) when (e.IsBusy && free.Elapsed < TimeSpan.FromSeconds(10))
                {
                    Thread.Sleep(50);
                }
            }
            Check(UpdateLock.Owner(lib) == null, "the lock is free after the hold");

            using (var ro = SeforimIndex.OpenReadOnly(lib))
            {
                Check(Hits(ro, "alpha") == 1, "a read-only open searches");
                try
                {
                    using (ro.OpenWriter(50_000_000, 1)) { }
                    Check(false, "a read-only open refuses a writer");
                }
                catch (SeforimEngineException) { }
            }

            // a failed reload names its kind
            File.WriteAllText(Path.Combine(lib, "meta.json"), "not an index");
            EngineErrorKind? kind = null;
            try { reader.Reload(); }
            catch (SeforimEngineException e) { kind = e.Kind; }
            Check(kind == EngineErrorKind.Damaged, "a reload of a damaged index: Damaged, got " + kind);
        }
    }
}
