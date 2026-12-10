using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using SeforimSearch.Engine.Native;

namespace SeforimSearch.Engine
{
    /// <summary>Which indexes of a user index set a search reads (<see cref="SearchOptions.Sources"/>).</summary>
    public enum UserSources
    {
        /// <summary>Every index of the set (the library first when one leads it): ONE search over the
        /// union of their segments, as over one combined index.</summary>
        All = 0,
        /// <summary>The index leading the set alone.</summary>
        Library = 1,
        /// <summary>The user indexes of the set alone.</summary>
        User = 2,
    }

    /// <summary>One line of a user document.</summary>
    public readonly struct UserDocumentLine
    {
        public UserDocumentLine(string text, long locator = 0, long? sectionId = null, bool noCross = false)
        {
            Text = text; Locator = locator; SectionId = sectionId; NoCross = noCross;
        }
        /// <summary>The line's text (indexed; kept only when the document is put with <c>storeText</c>).</summary>
        public string Text { get; }
        /// <summary>The host's locator of the line: a PDF page number, a FastDocView paragraph number.</summary>
        public long Locator { get; }
        /// <summary>The host's section (a PDF page): a new same-section scope starts wherever it changes,
        /// besides the heading rule (<see cref="ScopeKeys"/>, applied per document by <c>PutDocument</c>).</summary>
        public long? SectionId { get; }
        /// <summary>No phrase continues into or out of this line.</summary>
        public bool NoCross { get; }
    }

    /// <summary>A document of a user index.</summary>
    public sealed class UserDocumentInfo
    {
        /// <summary>The document's path as stored: separators are <c>/</c>, case kept (see <see cref="UserSpaceIndex.NormalizePath"/>).</summary>
        public string Path { get; internal set; } = "";
        /// <summary>The host's stamp of the file when it was put (size + mtime, a USN...).</summary>
        public string Stamp { get; internal set; } = "";
        /// <summary>Internal book id (the engine's, never chosen by the host).</summary>
        public long BookId { get; internal set; }
        public long Lines { get; internal set; }
        /// <summary>False: the index holds no line text; the host reads it from the file by locator.</summary>
        public bool Stored { get; internal set; }
    }

    /// <summary>Where a user line (a hit's <see cref="PlacedHit.LineId"/>) comes from.</summary>
    public sealed class UserLineSource
    {
        public string Path { get; internal set; } = "";
        /// <summary>The line's locator (a page, a paragraph number).</summary>
        public long Locator { get; internal set; }
        /// <summary>The line's number in its document (0-based).</summary>
        public long Line { get; internal set; }
        /// <summary>False: ask the host's file reader for the text, not <see cref="SeforimIndex.LineTexts"/>.</summary>
        public bool Stored { get; internal set; }
    }

    /// <summary>
    /// A user index (issue #44): documents that are not in the library, identified by FILE PATH.
    /// Typically one per folder the user picked. Writers, FM sidecar, info and a search of this
    /// index alone go through <see cref="Index"/>; several are searched together through a
    /// <see cref="UserSpaceIndexSet"/>. Dispose after the sets and writers using it.
    /// </summary>
    public sealed unsafe class UserSpaceIndex : IDisposable
    {
        private readonly UserIndexHandle _handle;
        private UserSpaceIndex(UserIndexHandle handle)
        {
            _handle = handle;
            Index = SeforimIndex.Wrap(new IndexHandle(NativeMethods.se_user_index_handle(handle)));
        }

        /// <summary>The user index as an index (open a writer, put documents, search it alone).
        /// Owned by this object: do not dispose it.</summary>
        public SeforimIndex Index { get; }

        /// <summary>Creates a fresh user index in <paramref name="directory"/>, WIPING it. Everything
        /// the engine writes stays inside that directory. <paramref name="options"/> must equal the
        /// library's and every other user index's it is searched with.</summary>
        public static UserSpaceIndex Create(string directory, IndexOptions? options = null)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            byte[] opts = (options ?? new IndexOptions()).ToWire();
            fixed (byte* d = dir)
            fixed (byte* o = opts)
                return new UserSpaceIndex(Interop.Check(
                    NativeMethods.se_user_index_create(d, (UIntPtr)dir.Length, o, (UIntPtr)opts.Length)));
        }

        /// <summary>Opens an existing user index (an error for a library index).</summary>
        public static UserSpaceIndex Open(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new UserSpaceIndex(Interop.Check(NativeMethods.se_user_index_open(d, (UIntPtr)dir.Length)));
        }

        /// <summary><see cref="Open"/>, or, when the index has an older layout - one the engine no longer
        /// reads (<see cref="SeforimEngineException.NeedsRebuild"/>), or one whose stored fields do not
        /// start with the fields <paramref name="options"/> declares now (an index built before a field
        /// was added to the line schema: it still opens, but cannot be searched together with one built
        /// now) - <see cref="Create"/> with <paramref name="options"/> (the library's) in its place.
        /// <paramref name="rebuilt"/> true: the index is new and empty (no documents), so the host feeds
        /// every document again.</summary>
        public static UserSpaceIndex OpenOrRebuild(string directory, IndexOptions options, out bool rebuilt)
        {
            rebuilt = false;
            if (!HasFieldsOf(directory, options))
            {
                rebuilt = true;
                return Create(directory, options);
            }
            try
            {
                return Open(directory);
            }
            catch (SeforimEngineException e) when (e.NeedsRebuild)
            {
                rebuilt = true;
                return Create(directory, options);
            }
        }

        /// <summary>The index's stored schema (<c>schema_spec.json</c> beside it) starts with the fields
        /// <paramref name="options"/> declares, in order (a user index adds its own after them). Names only:
        /// a new column changes them (and <see cref="IndexOptions.KeepMarks"/> adds <c>marked</c>). An index
        /// without the file is left to <see cref="Open"/> to judge.</summary>
        private static bool HasFieldsOf(string directory, IndexOptions options)
        {
            string file = System.IO.Path.Combine(directory, "schema_spec.json");
            if (!System.IO.File.Exists(file)) return true;
            List<string> stored = FieldNames(System.IO.File.ReadAllText(file));
            List<string> wanted = options.FieldNames();
            if (stored.Count < wanted.Count) return false;
            for (int i = 0; i < wanted.Count; i++)
                if (!string.Equals(stored[i], wanted[i], StringComparison.Ordinal)) return false;
            return true;
        }

        /// <summary>The declared fields' names, in order (each field object's <c>"name"</c>).</summary>
        private static List<string> FieldNames(string schemaJson)
        {
            var names = new List<string>();
            foreach (System.Text.RegularExpressions.Match m in System.Text.RegularExpressions.Regex.Matches(schemaJson, "\"name\"\\s*:\\s*\"([^\"]*)\""))
                names.Add(m.Groups[1].Value);
            return names;
        }

        /// <summary>The path in its stored form: <c>\</c> becomes <c>/</c>, empty segments are dropped, case is kept.
        /// Use it to compare a file path with <see cref="UserDocumentInfo.Path"/>.</summary>
        public static string NormalizePath(string path) =>
            string.Join("/", path.Split(new[] { '/', '\\' }, StringSplitOptions.RemoveEmptyEntries));

        /// <summary>The first internal id of user lines (2^62); a hit's line id from here is a user line.</summary>
        public static long IdBase { get { NativeAbi.EnsureLoaded(); return (long)NativeMethods.se_user_id_base(); } }

        internal IntPtr RawHandle => _handle.DangerousGetHandle();

        public void Dispose() => _handle.Dispose();
    }

    /// <summary>
    /// Several user indexes searched as ONE index (issue #44): the union of their segments, so every
    /// option, expansion cap, filter, count and BM25 statistic is global, exactly as over one combined
    /// index. No library is needed. The first index leads the set (the engine attaches the others to
    /// it); a set is fixed, build a new one when a folder is added or removed. The set does not own
    /// its indexes. A document may be in only one index of a set.
    /// </summary>
    public sealed class UserSpaceIndexSet
    {
        private readonly SeforimIndex _lead;

        /// <summary>The user indexes searched together.</summary>
        public IReadOnlyList<UserSpaceIndex> Indexes { get; }

        public UserSpaceIndexSet(IReadOnlyList<UserSpaceIndex> indexes)
        {
            if (indexes == null) throw new ArgumentNullException(nameof(indexes));
            if (indexes.Count == 0) throw new ArgumentException("a set needs at least one user index", nameof(indexes));
            Indexes = indexes;
            _lead = indexes[0].Index;
            var rest = new List<UserSpaceIndex>();
            for (int i = 1; i < indexes.Count; i++) rest.Add(indexes[i]);
            _lead.AttachUserIndexes(rest);
        }

        /// <summary>The set as an index: search (<see cref="SearchOptions.PathPrefixes"/> filters by path),
        /// counts, snippet sessions. Owned by the lead user index.</summary>
        public SeforimIndex Index => _lead;

        /// <summary>Every document of the set, by internal book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents() => _lead.Documents();

        /// <summary>Path, locator and line number of each hit line (null for an unknown id).</summary>
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) => _lead.LineSources(lineIds);

        /// <summary>The stored text of each line (null where <see cref="UserLineSource.Stored"/> is false:
        /// the host supplies those).</summary>
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) => _lead.LineTexts(lineIds);
    }

    public sealed unsafe partial class SeforimIndex
    {
        /// <summary>Attaches a SET of user indexes, replacing the earlier set (empty detaches). Prefer
        /// <see cref="UserSpaceIndexSet"/>. A search then reads this index and every attached one as one
        /// index (<see cref="UserSources"/>).</summary>
        public void AttachUserIndexes(IReadOnlyList<UserSpaceIndex> users)
        {
            var raw = new IntPtr[Math.Max(1, users.Count)];
            for (int i = 0; i < users.Count; i++) raw[i] = users[i].RawHandle;
            fixed (IntPtr* p = raw)
                Interop.Check(NativeMethods.se_index_attach_users(_handle, p, (UIntPtr)users.Count));
        }

        /// <summary>The documents of this user index and of the user indexes attached to it, by book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents()
        {
            var list = (List<object?>)Wire.Take(NativeMethods.se_index_documents(_handle), true)!;
            var result = new List<UserDocumentInfo>(list.Count);
            foreach (var o in list)
            {
                var d = (Dictionary<string, object?>)o!;
                result.Add(new UserDocumentInfo
                {
                    Path = (string)d["path"]!,
                    Stamp = (string)d["stamp"]!,
                    BookId = Json.ToLong(d["book_id"]),
                    Lines = Json.ToLong(d["lines"]),
                    Stored = (bool)d["stored"]!,
                });
            }
            return result;
        }

        /// <summary>Where each line comes from (path, locator, line number); null for a library line or an
        /// unknown id.</summary>
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds)
        {
            var ids = ToIds(lineIds);
            IntPtr raw;
            fixed (ulong* p = ids) raw = NativeMethods.se_index_line_sources(_handle, p, (UIntPtr)lineIds.Count);
            var list = (List<object?>)Wire.Take(raw)!;
            var result = new List<UserLineSource?>(list.Count);
            foreach (var o in list)
            {
                if (o == null) { result.Add(null); continue; }
                var d = (Dictionary<string, object?>)o;
                result.Add(new UserLineSource
                {
                    Path = (string)d["path"]!,
                    Locator = Json.ToLong(d["locator"]),
                    Line = Json.ToLong(d["line"]),
                    Stored = (bool)d["stored"]!,
                });
            }
            return result;
        }

        /// <summary>The stored texts of user lines; null for a line without one (a library line, an unknown id,
        /// or a document put with <c>storeText: false</c>: the host reads that text by locator and passes it
        /// to the snippet / locate calls as it does for library lines).</summary>
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds)
        {
            var ids = ToIds(lineIds);
            IntPtr raw;
            fixed (ulong* p = ids) raw = NativeMethods.se_index_line_texts(_handle, p, (UIntPtr)lineIds.Count);
            var list = (List<object?>)Wire.Take(raw)!;
            var result = new List<string?>(list.Count);
            foreach (var o in list) result.Add(o as string);
            return result;
        }

        private static ulong[] ToIds(IReadOnlyList<long> lineIds)
        {
            var ids = new ulong[Math.Max(1, lineIds.Count)];
            for (int i = 0; i < lineIds.Count; i++) ids[i] = (ulong)lineIds[i];
            return ids;
        }
    }

    public sealed unsafe partial class SeforimIndexWriter
    {
        /// <summary>Adds or replaces the document at <paramref name="path"/> in a USER index (visible after
        /// <see cref="Commit"/>, atomically with its registry). <paramref name="stamp"/> is the host's change
        /// stamp, listed by <see cref="SeforimIndex.Documents"/>. Each line carries its locator (a PDF page,
        /// a FastDocView paragraph number). <paramref name="storeText"/> true keeps the line texts in the index
        /// (PDF pages); false indexes them without keeping them (Word-type files: the host reads the text from
        /// the file by locator when the search needs it). Returns the internal book id.</summary>
        public long PutDocument(string path, string stamp, IReadOnlyList<UserDocumentLine> lines, bool storeText = true)
        {
            var w = new WireWriter();
            w.BeginObject().Field("path", path).Field("stamp", stamp ?? "").Field("store_text", storeText).Name("lines");
            new DocumentScopes().Write(w, lines);
            byte[] json = w.End().ToBytes();
            fixed (byte* j = json)
            {
                long r = NativeMethods.se_writer_put_document(_handle, j, (UIntPtr)json.Length);
                if (r < 0) throw new SeforimEngineException(Interop.LastError());
                return r;
            }
        }

        private DocumentScopes? _openDocument;

        /// <summary>Begins a STREAMED put of the document at <paramref name="path"/> (C ABI 55): the same result
        /// as <see cref="PutDocument"/>, its lines fed by <see cref="AddDocumentLines"/> in batches and closed by
        /// <see cref="EndDocument"/>, so no call holds the whole document. The old lines of the path are deleted
        /// here. One open document per writer: a begin, put, delete or commit while one is open throws
        /// (<see cref="Rollback"/> drops it). Returns the internal book id.</summary>
        public long BeginDocument(string path, string stamp, bool storeText = true)
        {
            byte[] json = new WireWriter().BeginObject().Field("path", path).Field("stamp", stamp ?? "").Field("store_text", storeText).End().ToBytes();
            long r;
            fixed (byte* j = json) r = NativeMethods.se_writer_doc_begin(_handle, j, (UIntPtr)json.Length);
            if (r < 0) throw new SeforimEngineException(Interop.LastError());
            _openDocument = new DocumentScopes();
            return r;
        }

        /// <summary>Adds the next lines of the open document. Line indexes and the scope rule (a new scope where
        /// <see cref="UserDocumentLine.SectionId"/> changes, also against the previous batch's last line) carry
        /// over from batch to batch. Returns the document's line count so far. A refused batch adds no line,
        /// but the scope state has moved on: <see cref="Rollback"/>.</summary>
        public long AddDocumentLines(IReadOnlyList<UserDocumentLine> batch)
        {
            var scopes = _openDocument ?? throw new InvalidOperationException("no open document: BeginDocument first");
            var w = new WireWriter();
            scopes.Write(w, batch);
            byte[] json = w.ToBytes();
            long r;
            fixed (byte* j = json) r = NativeMethods.se_writer_doc_lines(_handle, j, (UIntPtr)json.Length);
            if (r < 0) throw new SeforimEngineException(Interop.LastError());
            return r;
        }

        /// <summary>Ends the open document (visible after <see cref="Commit"/>); returns its line count.</summary>
        public long EndDocument()
        {
            long r = NativeMethods.se_writer_doc_end(_handle);
            if (r < 0) throw new SeforimEngineException(Interop.LastError());
            _openDocument = null;
            return r;
        }

        /// <summary>A document's lines in their wire form, batch after batch. Scopes (C ABI 49): the ScopeKeys
        /// rule within this one document (line indexes as ids, the document as one group, nothing committed
        /// before it) and a new scope wherever the host's section changes; the wire value is the index of the
        /// line opening the scope.</summary>
        private sealed class DocumentScopes
        {
            private readonly ScopeKeys _scopes = new ScopeKeys(_ => null, (_, __) => null);
            private long _next;
            private long? _lastSection;

            /// <summary>Writes <paramref name="lines"/> as one JSON array.</summary>
            public void Write(WireWriter w, IReadOnlyList<UserDocumentLine> lines)
            {
                w.BeginArray();
                foreach (var l in lines)
                {
                    long i = _next++;
                    bool sectionChange = i > 0 && l.SectionId != _lastSection;
                    _lastSection = l.SectionId;
                    long scope = _scopes.Next(i, 0, i, l.Text, null, sectionChange ? i : (long?)null);
                    _scopes.Accept();
                    w.BeginObject().Field("text", l.Text ?? "").Field("locator", l.Locator);
                    if (scope != i) w.Field("scope_key", scope);
                    if (l.NoCross) w.Field("no_cross", true);
                    w.End();
                }
                w.End();
            }
        }

        /// <summary>Deletes the documents at these paths (unknown paths are skipped); returns how many were
        /// indexed. Visible after <see cref="Commit"/>.</summary>
        public int DeleteDocuments(IEnumerable<string> paths)
        {
            var w = new WireWriter().BeginArray();
            foreach (var p in paths) w.String(p);
            byte[] json = w.End().ToBytes();
            fixed (byte* j = json)
            {
                long r = NativeMethods.se_writer_delete_documents(_handle, j, (UIntPtr)json.Length);
                if (r < 0) throw new SeforimEngineException(Interop.LastError());
                return (int)r;
            }
        }
    }
}
