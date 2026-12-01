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
        /// <summary>The host's section (a new section starts wherever it changes).</summary>
        public long? SectionId { get; }
        /// <summary>No phrase continues into or out of this line.</summary>
        public bool NoCross { get; }
    }

    /// <summary>A document of a user index.</summary>
    public sealed class UserDocumentInfo
    {
        /// <summary>The document's path as stored: separators are <c>/</c>, case kept (see <see cref="SeforimUserIndex.NormalizePath"/>).</summary>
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
    /// <see cref="SeforimUserIndexSet"/>. Dispose after the sets and writers using it.
    /// </summary>
    public sealed unsafe class SeforimUserIndex : IDisposable
    {
        private readonly UserIndexHandle _handle;
        private SeforimUserIndex(UserIndexHandle handle)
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
        public static SeforimUserIndex Create(string directory, IndexOptions? options = null)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            byte[] opts = Interop.ToUtf8((options ?? new IndexOptions()).ToJson());
            fixed (byte* d = dir)
            fixed (byte* o = opts)
                return new SeforimUserIndex(Interop.Check(
                    NativeMethods.se_user_index_create(d, (UIntPtr)dir.Length, o, (UIntPtr)opts.Length)));
        }

        /// <summary>Opens an existing user index (an error for a library index).</summary>
        public static SeforimUserIndex Open(string directory)
        {
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new SeforimUserIndex(Interop.Check(NativeMethods.se_user_index_open(d, (UIntPtr)dir.Length)));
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
    public sealed class SeforimUserIndexSet
    {
        private readonly SeforimIndex _lead;

        /// <summary>The user indexes searched together.</summary>
        public IReadOnlyList<SeforimUserIndex> Indexes { get; }

        public SeforimUserIndexSet(IReadOnlyList<SeforimUserIndex> indexes)
        {
            if (indexes == null) throw new ArgumentNullException(nameof(indexes));
            if (indexes.Count == 0) throw new ArgumentException("a set needs at least one user index", nameof(indexes));
            Indexes = indexes;
            _lead = indexes[0].Index;
            var rest = new List<SeforimUserIndex>();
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
        /// <see cref="SeforimUserIndexSet"/>. A search then reads this index and every attached one as one
        /// index (<see cref="UserSources"/>).</summary>
        public void AttachUserIndexes(IReadOnlyList<SeforimUserIndex> users)
        {
            var raw = new IntPtr[Math.Max(1, users.Count)];
            for (int i = 0; i < users.Count; i++) raw[i] = users[i].RawHandle;
            fixed (IntPtr* p = raw)
                Interop.Check(NativeMethods.se_index_attach_users(_handle, p, (UIntPtr)users.Count));
        }

        /// <summary>The documents of this user index and of the user indexes attached to it, by book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents()
        {
            var list = (List<object?>)Json.Parse(Interop.TakeString(NativeMethods.se_index_documents(_handle)), true)!;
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
            string json;
            fixed (ulong* p = ids) json = Interop.TakeString(NativeMethods.se_index_line_sources(_handle, p, (UIntPtr)lineIds.Count));
            var list = (List<object?>)Json.Parse(json)!;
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
            string json;
            fixed (ulong* p = ids) json = Interop.TakeString(NativeMethods.se_index_line_texts(_handle, p, (UIntPtr)lineIds.Count));
            var list = (List<object?>)Json.Parse(json)!;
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
            var inv = CultureInfo.InvariantCulture;
            var sb = new StringBuilder("{\"path\":");
            Json.WriteString(sb, path);
            sb.Append(",\"stamp\":");
            Json.WriteString(sb, stamp ?? "");
            sb.Append(",\"store_text\":").Append(storeText ? "true" : "false").Append(",\"lines\":[");
            for (int i = 0; i < lines.Count; i++)
            {
                if (i > 0) sb.Append(',');
                var l = lines[i];
                sb.Append("{\"text\":");
                Json.WriteString(sb, l.Text ?? "");
                sb.Append(",\"locator\":").Append(l.Locator.ToString(inv));
                if (l.SectionId.HasValue) sb.Append(",\"section_id\":").Append(l.SectionId.Value.ToString(inv));
                if (l.NoCross) sb.Append(",\"no_cross\":true");
                sb.Append('}');
            }
            sb.Append("]}");
            byte[] json = Interop.ToUtf8(sb.ToString());
            fixed (byte* j = json)
            {
                long r = NativeMethods.se_writer_put_document(_handle, j, (UIntPtr)json.Length);
                if (r < 0) throw new SeforimEngineException(Interop.LastError());
                return r;
            }
        }

        /// <summary>Deletes the documents at these paths (unknown paths are skipped); returns how many were
        /// indexed. Visible after <see cref="Commit"/>.</summary>
        public int DeleteDocuments(IEnumerable<string> paths)
        {
            var sb = new StringBuilder("[");
            bool first = true;
            foreach (var p in paths)
            {
                if (!first) sb.Append(',');
                first = false;
                Json.WriteString(sb, p);
            }
            sb.Append(']');
            byte[] json = Interop.ToUtf8(sb.ToString());
            fixed (byte* j = json)
            {
                long r = NativeMethods.se_writer_delete_documents(_handle, j, (UIntPtr)json.Length);
                if (r < 0) throw new SeforimEngineException(Interop.LastError());
                return (int)r;
            }
        }
    }
}
