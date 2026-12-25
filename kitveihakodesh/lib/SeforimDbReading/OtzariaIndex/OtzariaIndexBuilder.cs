using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Threading;
using KitveiHakodesh.Search;

namespace KitveiHakodesh.SeforimDbReading.OtzariaIndex
{
    /// <summary>
    /// Otzaria's library index format, for a Kitvei HaKodesh that uses Otzaria's seforim.db and so shares
    /// Otzaria's index folder: word positions, nikud / te'amim kept, each line with its footnotes as parts laid
    /// out as Otzaria lays them (<see cref="OtzariaNoteLayout"/>, payload <c>"note_layout":"otzaria"</c>). The
    /// C# twin of the Dart package's <c>IndexOptions(positions: true, keepMarks: true, textParts: true)</c> (Otzaria's <c>SeforimBackend.indexOptions</c>; an index of lines of parts always lays footnotes
    /// out as Otzaria does and records <c>noteLayoutPayload</c>) and of
    /// <c>SeforimIndexBuilder.needsBuild</c>, so each program accepts the other's index as is.
    /// </summary>
    public static class OtzariaIndexFormat
    {
        /// <summary>The payload value of Otzaria's footnote layout (Dart <c>noteLayoutPayload</c>).</summary>
        public const string NoteLayoutValue = "otzaria";

        /// <summary>The index options of Otzaria's library index.</summary>
        public static IndexOptions Options() => new IndexOptions { Positions = true, KeepMarks = true, TextParts = true };

        /// <summary>True when an index of <paramref name="info"/> lays footnotes out as Otzaria does (Dart
        /// <c>IndexInfo.oldNoteLayout</c> false: lines of parts and the payload's <c>"note_layout":"otzaria"</c>).</summary>
        public static bool HasOtzariaNoteLayout(IndexInfo info) =>
            info.TextParts && info.Payload != null
            && info.Payload.IndexOf("\"note_layout\":\"" + NoteLayoutValue + "\"", StringComparison.Ordinal) >= 0;

        /// <summary>True when <paramref name="info"/> is a finished build in Otzaria's format (Dart
        /// <c>SeforimIndexBuilder.needsBuild</c> with Otzaria's options, inverted).</summary>
        public static bool IsBuilt(IndexInfo info)
        {
            if (!info.Positions || !info.KeepMarks || !info.TextParts || !HasOtzariaNoteLayout(info)) return false;
            string? p = info.Payload;
            return p != null && p.IndexOf("\"lines\"", StringComparison.Ordinal) >= 0
                && p.IndexOf("\"chunk_keys\"", StringComparison.Ordinal) < 0;
        }

        /// <summary>True when <paramref name="directory"/> holds no usable index of Otzaria's format: missing,
        /// not openable (an older format), built without a payload, or with other options (Dart
        /// <c>SeforimIndexBuilder.needsBuild(dir, options: Otzaria's)</c>). Decide under the folder's update lock
        /// (<see cref="OtzariaIndexBuilder.TakeUpdateLockWaiting"/>): the other program may be building it.</summary>
        public static bool NeedsBuild(string directory)
        {
            if (!SeforimIndex.Exists(directory)) return true;
            try
            {
                using var index = SeforimIndex.OpenReadOnly(directory);
                return !IsBuilt(index.GetInfo());
            }
            catch (SeforimEngineException)
            {
                return true;
            }
        }

        /// <summary>The payload of a finished build (Dart <c>buildIndexFromDb</c>'s last commit):
        /// <c>{"lines":N,"db":"fingerprint","notes":0|1,"note_layout":"otzaria"}</c>.</summary>
        public static string BuildPayload(long lines, string fingerprint, bool hasNotes) =>
            "{\"lines\":" + lines.ToString(CultureInfo.InvariantCulture) + ",\"db\":\"" + fingerprint + "\",\"notes\":"
            + (hasNotes ? "1" : "0") + ",\"note_layout\":\"" + NoteLayoutValue + "\"}";
    }

    /// <summary>A progress report of <see cref="OtzariaIndexBuilder"/>.</summary>
    public readonly struct OtzariaBuildProgress
    {
        public OtzariaBuildProgress(string stage, long done, long total, string? message = null)
        {
            Stage = stage; Done = done; Total = total; Message = message;
        }

        /// <summary><c>waiting</c> (another program holds the folder), <c>indexing</c>, <c>merging</c>,
        /// <c>sidecar</c>, <c>updating</c> (a per-book update), <c>done</c>.</summary>
        public string Stage { get; }
        public long Done { get; }
        public long Total { get; }
        /// <summary>For <c>waiting</c>: who holds the folder; for <c>indexing</c>: a line skipped; for <c>done</c>: what
        /// was updated or how many lines were skipped.</summary>
        public string? Message { get; }
        public override string ToString() => Stage + " " + Done + "/" + Total + (Message == null ? "" : " " + Message);
    }

    /// <summary>What <see cref="OtzariaIndexBuilder.Ensure"/> did.</summary>
    public enum OtzariaEnsureOutcome
    {
        /// <summary>The index was up to date (built, every book's hash as recorded): nothing written.</summary>
        Kept,
        /// <summary>The per-book update wrote the changed books.</summary>
        Updated,
        /// <summary>A full build.</summary>
        Built,
    }

    /// <summary>The outcome of <see cref="OtzariaIndexBuilder.Ensure"/>, with the per-book update's report when
    /// one ran.</summary>
    public sealed class OtzariaEnsureResult
    {
        public OtzariaEnsureResult(OtzariaEnsureOutcome outcome, OtzariaBookUpdateReport? update,
            IReadOnlyList<OtzariaSkippedLine> skipped)
        {
            Outcome = outcome; Update = update; Skipped = skipped;
        }

        public OtzariaEnsureOutcome Outcome { get; }
        public OtzariaBookUpdateReport? Update { get; }
        /// <summary>The lines the build or update could not read or lay out (indexed empty, or a note left out).</summary>
        public IReadOnlyList<OtzariaSkippedLine> Skipped { get; }
        public override string ToString() => Outcome.ToString().ToLowerInvariant() + (Update == null ? "" : " (" + Update + ")")
            + (Outcome == OtzariaEnsureOutcome.Built && Skipped.Count > 0 ? "; " + Skipped.Count + " lines skipped (indexed empty)" : "");
    }

    /// <summary>
    /// Builds an index of Otzaria's format (<see cref="OtzariaIndexFormat"/>) from seforim.db, document for
    /// document as the Dart package's <c>buildIndexFromDb</c> (<c>otzaria/lib/index_builder.dart</c>:
    /// <c>bookLineDocuments(textParts: true)</c>, the writer's scope-key rule
    /// <c>scope_keys.dart</c>, the payload), so Otzaria opens it without a rebuild. The whole build holds the
    /// folder's update lock and waits while another program (Otzaria) holds it.
    /// </summary>
    public static class OtzariaIndexBuilder
    {
        /// <summary>This program's name on the folder's update lock.</summary>
        public const string DefaultLockOwner = "Kitvei HaKodesh";

        /// <summary>Lines per commit of the full build (Dart <c>fullBuildLinesPerCommit</c>).</summary>
        public const int LinesPerCommit = 1000000;

        /// <summary>How long <see cref="TakeUpdateLockWaiting"/> waits between tries.</summary>
        public static readonly TimeSpan LockRetryDelay = TimeSpan.FromMilliseconds(500);

        /// <summary>Takes <paramref name="directory"/>'s update lock (created if missing), waiting while another
        /// process holds it (an update by one program waits for the other's, never builds over it).
        /// <paramref name="onWait"/> is called once when it has to wait, with the holder (null when unknown).
        /// Cancellation throws <see cref="OperationCanceledException"/>.</summary>
        public static UpdateLock TakeUpdateLockWaiting(string directory, string owner = DefaultLockOwner,
            CancellationToken ct = default, Action<UpdateLockOwner?>? onWait = null)
        {
            bool reported = false;
            while (true)
            {
                try
                {
                    return UpdateLock.Take(directory, owner);
                }
                catch (SeforimEngineException e) when (e.IsBusy)
                {
                }
                ct.ThrowIfCancellationRequested();
                if (!reported)
                {
                    reported = true;
                    onWait?.Invoke(UpdateLock.Owner(directory));
                }
                if (ct.WaitHandle.WaitOne(LockRetryDelay)) ct.ThrowIfCancellationRequested();
            }
        }

        /// <summary>The documents a build feeds for real book <paramref name="bookId"/> (Dart
        /// <c>bookLineDocuments(textParts: true)</c>): its lines in reading order
        /// with positions from <paramref name="position"/>, each laid out with its footnotes
        /// (<see cref="OtzariaNoteLayout.NoteParts"/>; the <c>line_note</c> rows read per 1000 lines), a heading
        /// line (<c>&lt;h</c>) never crossed. Scope keys are left unset (<see cref="ScopeKeys"/>). A notes book
        /// feeds nothing. <paramref name="skipped"/> (a build or update passes it): a line that cannot be read or laid
        /// out is fed empty, a note that cannot be read is left out, and each is added to it. Null: such a line throws,
        /// naming it.</summary>
        public static IEnumerable<LineDocument> BookLineDocuments(OtzariaSeforimSource db, long bookId, long position,
            ICollection<OtzariaSkippedLine>? skipped = null)
        {
            if (SeforimDbNoteIds.IsVirtual(bookId)) yield break;
            var unreadable = skipped == null ? null : new Dictionary<long, string>();
            var chunk = new List<OtzariaDbLine>(1000);
            foreach (var line in db.BookLines(bookId, unreadable))
            {
                chunk.Add(line);
                if (chunk.Count == 1000)
                {
                    foreach (var d in Flush(db, chunk, position, unreadable, skipped)) yield return d;
                    position += chunk.Count;
                    chunk.Clear();
                }
            }
            foreach (var d in Flush(db, chunk, position, unreadable, skipped)) yield return d;
            if (skipped != null) foreach (var e in unreadable!) skipped.Add(new OtzariaSkippedLine(bookId, e.Key, e.Value));
        }

        private static List<LineDocument> Flush(OtzariaSeforimSource db, List<OtzariaDbLine> chunk, long position,
            Dictionary<long, string>? unreadable, ICollection<OtzariaSkippedLine>? skipped)
        {
            var docs = new List<LineDocument>(chunk.Count);
            if (chunk.Count == 0) return docs;
            Dictionary<long, List<OtzariaLineNote>>? rows = null;
            if (db.HasNotes)
            {
                var ids = new List<long>(chunk.Count);
                foreach (var l in chunk) ids.Add(l.Id);
                rows = db.LineNoteRows(ids, unreadable);
            }
            foreach (var line in chunk)
            {
                List<OtzariaLineNote>? notes = null;
                rows?.TryGetValue(line.Id, out notes);
                string text;
                List<string>? parts;
                try
                {
                    (text, parts) = OtzariaNoteLayout.NoteParts(line.Text, notes);
                }
                catch (Exception e) when (skipped != null)
                {
                    skipped.Add(new OtzariaSkippedLine(line.BookId, line.Id, "line could not be laid out, indexed empty: " + e.Message));
                    (text, parts) = ("", null);
                }
                docs.Add(new LineDocument
                {
                    LineId = line.Id,
                    Position = position++,
                    BookId = line.BookId,
                    Text = text,
                    Parts = parts,
                    NoCross = line.Text.StartsWith("<h", StringComparison.Ordinal),
                });
            }
            return docs;
        }

        /// <summary>The scope-key rule of Otzaria's writer (Dart <c>ScopeKeyRule</c>) over a build's feed,
        /// where no line has an anchor or a key of its own: a line opens a scope (key = its id) when its text
        /// starts with <c>&lt;h</c> or it is the first line of its book; any other line takes the running
        /// key. (A per-book update's first line also opens one: its book was deleted first.)</summary>
        public sealed class ScopeKeys
        {
            private bool _started;
            private long _book, _key;

            public long Next(in LineDocument doc)
            {
                if (doc.Text != null && doc.Text.StartsWith("<h", StringComparison.Ordinal) || !_started || doc.BookId != _book)
                    _key = doc.LineId;
                _started = true;
                _book = doc.BookId;
                return _key;
            }
        }

        /// <summary>The documents of a full build in feed order, scope keys set (what <see cref="Build"/>
        /// writes; also the parity dump's source). <paramref name="maxBooks"/> &gt; 0: the first books only.
        /// <paramref name="skipped"/>: as <see cref="BookLineDocuments"/>.</summary>
        public static IEnumerable<LineDocument> BuildFeed(OtzariaSeforimSource db, int maxBooks = 0,
            ICollection<OtzariaSkippedLine>? skipped = null)
        {
            var order = db.CatalogBookOrder();
            int books = 0;
            long position = 0;
            var keys = new ScopeKeys();
            foreach (long book in order)
            {
                if (maxBooks > 0 && books++ >= maxBooks) yield break;
                foreach (var doc in BookLineDocuments(db, book, position, skipped))
                {
                    var d = doc;
                    d.ScopeKey = keys.Next(d);
                    position++;
                    yield return d;
                }
            }
        }

        /// <summary>
        /// Builds <paramref name="directory"/> from seforim.db at <paramref name="databasePath"/> when it needs a
        /// build (<see cref="OtzariaIndexFormat.NeedsBuild"/>, decided under the folder's update lock, after
        /// waiting for another program's update). Returns false when the index was kept (another program built
        /// it, or it was built already). Synchronous; run it on a background thread.
        /// </summary>
        public static bool BuildIfNeeded(string databasePath, string directory, IProgress<OtzariaBuildProgress>? progress = null,
            CancellationToken ct = default, string owner = DefaultLockOwner, int maxBooks = 0)
        {
            using var hold = TakeUpdateLockWaiting(directory, owner, ct,
                o => progress?.Report(new OtzariaBuildProgress("waiting", 0, 0,
                    o == null || string.IsNullOrEmpty(o.Host) ? "another program" : o.Host)));
            if (!OtzariaIndexFormat.NeedsBuild(directory)) return false;
            BuildLocked(databasePath, directory, progress, ct, maxBooks);
            return true;
        }

        /// <summary>
        /// Brings <paramref name="directory"/> up to date with seforim.db at <paramref name="databasePath"/>, as
        /// Otzaria's start-up does (Dart <c>SeforimIndexBuilder.ensure</c>): under the folder's update lock (waiting
        /// while another program holds it, then deciding on what that program left), a full build when the folder
        /// needs one (<see cref="OtzariaIndexFormat.NeedsBuild"/>), else the per-book update
        /// (<see cref="OtzariaBookUpdates.UpdateChangedBooks"/>, waiting for its background merge), and a full build
        /// when the update cannot serve the change. Synchronous; run it on a background thread. A cancel in a merge
        /// or in the sidecar build keeps what was committed, searchable; the merge is done by the next open.
        /// </summary>
        public static OtzariaEnsureResult Ensure(string databasePath, string directory, IProgress<OtzariaBuildProgress>? progress = null,
            CancellationToken ct = default, string owner = DefaultLockOwner, Action<string>? log = null)
        {
            using var hold = TakeUpdateLockWaiting(directory, owner, ct,
                o => progress?.Report(new OtzariaBuildProgress("waiting", 0, 0,
                    o == null || string.IsNullOrEmpty(o.Host) ? "another program" : o.Host)));
            return EnsureLocked(databasePath, directory, progress, ct, log);
        }

        /// <summary><see cref="Ensure"/> for a caller that holds <paramref name="directory"/>'s update lock
        /// (<see cref="TakeUpdateLockWaiting"/>).</summary>
        public static OtzariaEnsureResult EnsureLocked(string databasePath, string directory, IProgress<OtzariaBuildProgress>? progress = null,
            CancellationToken ct = default, Action<string>? log = null)
        {
            if (OtzariaIndexFormat.NeedsBuild(directory))
            {
                var skipped = BuildLocked(databasePath, directory, progress, ct, 0);
                LogSkipped(log, skipped);
                return new OtzariaEnsureResult(OtzariaEnsureOutcome.Built, null, skipped);
            }
            OtzariaBookUpdateReport report;
            using (var db = new OtzariaSeforimSource(databasePath))
            using (var index = SeforimIndex.Open(directory))
            {
                progress?.Report(new OtzariaBuildProgress("updating", 0, 0));
                report = OtzariaBookUpdates.UpdateChangedBooks(index, db, log, ct: ct);
                // also a merge the open restarted (a build cancelled in its merge)
                if (report.Applicable && (report.MergeStarted || index.BackgroundMergeRunning))
                {
                    using (ct.Register(index.StopBackgroundMerge)) index.WaitBackgroundMerge();
                    ct.ThrowIfCancellationRequested();
                }
            }
            if (!report.Applicable)
            {
                log?.Invoke(report.ToString());
                var skipped = BuildLocked(databasePath, directory, progress, ct, 0);
                LogSkipped(log, skipped);
                return new OtzariaEnsureResult(OtzariaEnsureOutcome.Built, report, skipped);
            }
            LogSkipped(log, report.Skipped);
            progress?.Report(new OtzariaBuildProgress("done", report.LinesWritten, report.LinesWritten, report.ToString()));
            return new OtzariaEnsureResult(report.NothingChanged ? OtzariaEnsureOutcome.Kept : OtzariaEnsureOutcome.Updated, report, report.Skipped);
        }

        /// <summary>The most skipped lines reported one by one (their count is always reported).</summary>
        private const int SkippedReports = 100;

        private static void LogSkipped(Action<string>? log, IReadOnlyList<OtzariaSkippedLine> skipped)
        {
            if (log == null) return;
            foreach (var s in skipped.Take(SkippedReports)) log("skipped: " + s);
        }

        /// <summary>Builds a fresh index (Dart <c>buildIndexFromDb</c>) whatever the folder holds, under its
        /// update lock (waiting for another program's update). Returns the lines it could not read or lay out
        /// (indexed empty; the first ones also reported as progress messages).</summary>
        public static IReadOnlyList<OtzariaSkippedLine> Build(string databasePath, string directory, IProgress<OtzariaBuildProgress>? progress = null,
            CancellationToken ct = default, string owner = DefaultLockOwner, int maxBooks = 0)
        {
            using var hold = TakeUpdateLockWaiting(directory, owner, ct,
                o => progress?.Report(new OtzariaBuildProgress("waiting", 0, 0,
                    o == null || string.IsNullOrEmpty(o.Host) ? "another program" : o.Host)));
            return BuildLocked(databasePath, directory, progress, ct, maxBooks);
        }

        private static List<OtzariaSkippedLine> BuildLocked(string databasePath, string directory, IProgress<OtzariaBuildProgress>? progress,
            CancellationToken ct, int maxBooks)
        {
            using var db = new OtzariaSeforimSource(databasePath);
            db.CheckNoteIds();
            long total = 0;
            if (progress != null)
            {
                int n = 0;
                foreach (long b in db.CatalogBookOrder())
                {
                    if (maxBooks > 0 && n++ >= maxBooks) break;
                    if (!SeforimDbNoteIds.IsVirtual(b)) total += db.BookLineCount(b);
                }
            }
            var skipped = new List<OtzariaSkippedLine>();
            // the database and the per-book record as of the build's start (Dart index_builder), stored with the last
            // commit: a change made while it runs is not stamped as built (the next update sees it)
            string fingerprint = db.Fingerprint();
            var hashes = db.BookContentHashes();
            if (hashes != null && maxBooks > 0)
            {
                // a partial build records only the books it fed (the next update adds the rest)
                var fed = new HashSet<long>(db.CatalogBookOrder().Take(maxBooks));
                hashes = hashes.Where(e => fed.Contains(e.Key)).ToDictionary(e => e.Key, e => e.Value);
            }
            var counts = db.BookLineCounts();
            var order = OtzariaBookUpdates.BookOrder(db);
            // The engine's create empties the folder, or replaces the index in place at the first commit while
            // another program has it open: never a folder delete.
            var index = SeforimIndex.Create(directory, OtzariaIndexFormat.Options());
            bool complete = false;
            try
            {
                var w = index.OpenWriter();
                long position = 0;
                try
                {
                    progress?.Report(new OtzariaBuildProgress("indexing", 0, total));
                    long sinceCommit = 0;
                    int inBatch = 0, reported = 0;
                    foreach (var doc in BuildFeed(db, maxBooks, skipped))
                    {
                        w.Add(doc);
                        position++;
                        ReportSkipped();
                        // Dart commits at its 1000-line batch boundaries once 1,000,000 lines are in
                        if (++inBatch == 1000)
                        {
                            inBatch = 0;
                            ct.ThrowIfCancellationRequested();
                            sinceCommit += 1000;
                            if (position % 20000 == 0) progress?.Report(new OtzariaBuildProgress("indexing", position, total));
                            // no payload yet: a build stopped here still reads as not built
                            if (sinceCommit >= LinesPerCommit) { w.Commit(); sinceCommit = 0; }
                        }
                    }
                    ReportSkipped();
                    void ReportSkipped()
                    {
                        for (; reported < skipped.Count && reported < SkippedReports; reported++)
                            progress?.Report(new OtzariaBuildProgress("indexing", position, total, "skipped: " + skipped[reported]));
                    }
                    string payload = OtzariaIndexFormat.BuildPayload(position, fingerprint, db.HasNotes);
                    w.Commit(hashes == null ? payload : OtzariaBookUpdates.WithBookRecord(payload, hashes, counts, order));
                    complete = true;
                }
                catch
                {
                    try { w.Rollback(); } catch (SeforimEngineException) { }
                    w.Dispose();
                    throw;
                }
                progress?.Report(new OtzariaBuildProgress("indexing", position, total));
                progress?.Report(new OtzariaBuildProgress("merging", 0, 0));
                using (w) w.MergeAndClose(ct);
                progress?.Report(new OtzariaBuildProgress("sidecar", 0, 0));
                index.BuildFmSidecar(ct);
                progress?.Report(new OtzariaBuildProgress("done", position, total,
                    skipped.Count > 0 ? skipped.Count + " lines skipped (indexed empty)" : null));
            }
            catch (OperationCanceledException) when (complete)
            {
                // cancelled in the merge or the sidecar build: every line is committed and searchable. The next open
                // merges it in the background; a missing sidecar is rebuilt by the first search that wants it
                index.Dispose();
                throw;
            }
            catch
            {
                index.Dispose();
                // what was built is dropped (left as is while another program has the index open: its commits
                // carry no payload, so it reads as not built)
                try { SeforimIndex.Create(directory, OtzariaIndexFormat.Options()).Dispose(); } catch (SeforimEngineException) { }
                throw;
            }
            index.Dispose();
            return skipped;
        }
    }
}
