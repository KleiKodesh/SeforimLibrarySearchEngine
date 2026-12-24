using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using KitveiHakodesh.Search;

namespace KitveiHakodesh.SeforimDbReading.SeforimDbFullTextSearch
{
    // The user indexes (issue #44): host documents that are not in the library (a user's folders of
    // Word files and PDFs), kept in SEPARATE line indexes with their own directories and searched with
    // the library (or alone) as ONE index through the engine's peers. This is Kitvei HaKodesh's usage
    // on the engine binding's generic API: the schema (the library's + a stored text column and a path
    // facet), the id layout, the registry of documents (the index's commit payload), path rules and
    // the process-wide pool of document numbers.
    //
    // Ids (unique across every index of a set: the union's order, cross-line position + 1, per-book
    // counts): book id IdBase + n, line id = position = IdBase + (n << LineBits) + line, n = 40 bits of a
    // hash of the document's path and stamp (DocNumber). The library's ids stay below IdBase.

    /// <summary>One line of a user document.</summary>
    public readonly struct UserDocumentLine
    {
        public UserDocumentLine(string text, long locator = 0, long? scopeKey = null, bool noCross = false, string? reference = null)
        {
            Text = text; Locator = locator; ScopeKey = scopeKey; NoCross = noCross; Reference = reference;
        }
        /// <summary>The host's reference of the line (e.g. a PDF page's "title, bookmark, page N"), kept in the
        /// documents registry (one entry per run of lines with the same locator and reference) and given back as
        /// <see cref="UserLineSource.Reference"/>. Null: none.</summary>
        public string? Reference { get; }
        /// <summary>The line's text (indexed; kept only when the document is put with <c>storeText</c>).</summary>
        public string Text { get; }
        /// <summary>The host's locator of the line: a PDF page number, a FastDocView paragraph number.</summary>
        public long Locator { get; }
        /// <summary>The line's same-section scope (see <see cref="DocumentSectionScopes"/>): the index (0-based,
        /// within the document) of the line opening the scope, at most the line's own index. Null: the line
        /// opens a scope of its own.</summary>
        public long? ScopeKey { get; }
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
        /// <summary>Internal book id (from the path and stamp, never chosen by the host).</summary>
        public long BookId { get; internal set; }
        public long Lines { get; internal set; }
        /// <summary>False: the index holds no line text; the host reads it from the file by locator.</summary>
        public bool Stored { get; internal set; }
    }

    /// <summary>Where a user line (a hit's line id) comes from.</summary>
    public sealed class UserLineSource
    {
        public string Path { get; internal set; } = "";
        /// <summary>The line's locator (a page, a paragraph number).</summary>
        public long Locator { get; internal set; }
        /// <summary>The line's number in its document (0-based).</summary>
        public long Line { get; internal set; }
        /// <summary>False: ask the host's file reader for the text, not <see cref="UserSpaceIndex.LineTexts"/>.</summary>
        public bool Stored { get; internal set; }
        /// <summary>The reference the host put with the line (<see cref="UserDocumentLine.Reference"/>); null when none.</summary>
        public string? Reference { get; internal set; }
    }

    /// <summary>
    /// A user index: documents that are not in the library, identified by FILE PATH, typically one index
    /// per folder the user picked. Write with <see cref="OpenWriter"/>; search it alone through
    /// <see cref="Index"/>, with others through a <see cref="UserSpaceIndexSet"/>, or with the library
    /// through <see cref="AttachTo"/>. Dispose after the sets and writers using it.
    /// </summary>
    public sealed class UserSpaceIndex : IDisposable
    {
        /// <summary>The first id of user lines and documents (2^62); library ids stay below.</summary>
        public const long IdBase = 1L << 62;
        /// <summary>Bits of the line number inside a document's ids (4M lines per document).</summary>
        public const int LineBits = 22;
        /// <summary>Bits of the document number (a hash of its path).</summary>
        public const int DocBits = 40;
        /// <summary>The stored line text column.</summary>
        public const string TextField = "doc_text";
        /// <summary>The path facet column (every ancestor folder is a term of the line).</summary>
        public const string PathField = "path";

        private readonly SharedSeforimIndex _shared;
        internal readonly long Uid;
        internal Registry Committed;

        private UserSpaceIndex(SharedSeforimIndex shared, string directory)
        {
            _shared = shared;
            Directory = directory;
            try
            {
                Index.SetRules(new IndexRules { FullBuild = false, Resort = false, Peer = true });
                var info = Index.GetInfo();
                Committed = Registry.Parse(info.Payload);
                // lines but no documents: the registry is not in the host payload (an index written by the
                // engine's own user documents, before 3ff5dd2, kept it in a payload section this code cannot
                // read); re-putting into it would leave every old line in place
                if (Committed.Docs.Count == 0 && info.NumLines > 0)
                    throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + directory
                        + " holds lines but no documents registry (an older layout)", EngineErrorKind.NeedsRebuild);
            }
            catch
            {
                shared.Dispose();
                throw;
            }
            Uid = DocumentNumberPool.Register(this);
        }

        /// <summary>The index directory.</summary>
        public string Directory { get; }

        /// <summary>The user index as an index (search it alone, info, FM sidecar). Owned by this object: do
        /// not dispose it; write through <see cref="OpenWriter"/>.</summary>
        public SeforimIndex Index => _shared.Index;

        internal SharedSeforimIndex Shared => _shared;

        /// <summary>A user index's options: the library's (<paramref name="library"/>, which every index
        /// searched with it must equal) plus the stored text and the path facet.</summary>
        public static IndexOptions OptionsOver(IndexOptions? library)
        {
            var o = (library ?? new IndexOptions()).Clone();
            o.ExtraFields.Add(new IndexField(TextField, IndexFieldKind.Text, indexed: false, stored: true));
            o.ExtraFields.Add(new IndexField(PathField, IndexFieldKind.Facet, indexed: true, stored: false));
            return o;
        }

        /// <summary>Creates a fresh user index in <paramref name="directory"/>, WIPING it. <paramref name="options"/>
        /// = the library's options (see <see cref="OptionsOver"/>).</summary>
        public static UserSpaceIndex Create(string directory, IndexOptions? options = null) =>
            new UserSpaceIndex(SharedSeforimIndex.Create(directory, OptionsOver(options)), directory);

        /// <summary>Opens an existing user index. An index without the user columns, one whose documents
        /// registry this code does not read, or one holding lines with no registry (an older layout), throws a <see cref="SeforimEngineException"/>
        /// with <see cref="SeforimEngineException.NeedsRebuild"/>.</summary>
        public static UserSpaceIndex Open(string directory)
        {
            var shared = SharedSeforimIndex.Open(directory);
            if (!HasUserFields(directory))
            {
                shared.Dispose();
                throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + directory + " is not a user index", EngineErrorKind.NeedsRebuild);
            }
            return new UserSpaceIndex(shared, directory);
        }

        /// <summary><see cref="Open"/>, or, when the index has an older layout (<see cref="SeforimEngineException.NeedsRebuild"/>)
        /// or its stored fields do not start with the fields <paramref name="options"/> (the library's) declares now,
        /// <see cref="Create"/> in its place. <paramref name="rebuilt"/> true: the index is new and empty, so the
        /// host feeds every document again.</summary>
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

        private static List<string>? StoredFieldNames(string directory)
        {
            string file = System.IO.Path.Combine(directory, "schema_spec.json");
            if (!File.Exists(file)) return null;
            using var doc = JsonDocument.Parse(File.ReadAllText(file));
            var names = new List<string>();
            if (doc.RootElement.TryGetProperty("fields", out var fields))
                foreach (var f in fields.EnumerateArray())
                    if (f.TryGetProperty("name", out var n)) names.Add(n.GetString() ?? "");
            return names;
        }

        /// <summary>The stored schema starts with the fields <paramref name="options"/> declares, in order (names
        /// only). An index without the file is left to <see cref="Open"/> to judge.</summary>
        private static bool HasFieldsOf(string directory, IndexOptions options)
        {
            var stored = StoredFieldNames(directory);
            if (stored == null) return true;
            var wanted = options.FieldNames();
            if (stored.Count < wanted.Count) return false;
            for (int i = 0; i < wanted.Count; i++)
                if (!string.Equals(stored[i], wanted[i], StringComparison.Ordinal)) return false;
            return true;
        }

        private static bool HasUserFields(string directory)
        {
            var stored = StoredFieldNames(directory);
            return stored == null || (stored.Contains(TextField) && stored.Contains(PathField));
        }

        /// <summary>The path in its stored form: <c>\</c> becomes <c>/</c>, empty segments are dropped, case is kept,
        /// and a POSIX absolute path keeps its root (<c>/home/a.pdf</c>), as Dart's <c>normalizeUserPath</c>.</summary>
        public static string NormalizePath(string path)
        {
            string joined = string.Join("/", path.Split(new[] { '/', '\\' }, StringSplitOptions.RemoveEmptyEntries));
            return path.StartsWith("/", StringComparison.Ordinal) && joined.Length > 0 ? "/" + joined : joined;
        }

        /// <summary>True for an id of the user range.</summary>
        public static bool IsUserId(long id) => id >= IdBase;

        /// <summary>The line id of line <paramref name="line"/> of document number <paramref name="no"/>.</summary>
        internal static long LineId(long no, long line) => IdBase + (no << LineBits) + line;

        /// <summary>The document number of a (normalized) path in the version its host's stamp names: 40 bits of a
        /// fixed 64-bit hash (FNV-1a over the path, a zero byte and the stamp, + a finalizer), the same in every index
        /// and in Dart's <c>userDocNumber</c>; <paramref name="salt"/> re-hashes when it is taken.</summary>
        internal static long DocNumber(string path, string stamp, ulong salt)
        {
            unchecked
            {
                ulong h = 0xcbf29ce484222325UL ^ (salt * 0x9e3779b97f4a7c15UL);
                foreach (byte b in Encoding.UTF8.GetBytes(path + "\0" + stamp))
                    h = (h ^ b) * 0x100000001b3UL;
                h ^= h >> 33;
                h *= 0xff51afd7ed558ccdUL;
                h ^= h >> 33;
                return (long)(h & ((1UL << DocBits) - 1));
            }
        }

        /// <summary>Re-reads the committed documents (after another handle wrote the index).</summary>
        public void Reload()
        {
            Index.Reload();
            Committed = Registry.Parse(Index.GetInfo().Payload);
            DocumentNumberPool.Sync(Uid, Committed);
        }

        /// <summary>Opens the index's writer (one per index directory). <paramref name="lowPriority"/>: background
        /// indexing threads (<see cref="SeforimIndex.OpenWriter(long, int, bool)"/>).</summary>
        public UserSpaceWriter OpenWriter(long heapBytes, int threads = 0, bool lowPriority = false) =>
            new UserSpaceWriter(this, Index.OpenWriter(heapBytes, threads, lowPriority));

        /// <summary>The documents of this index, by internal book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents() => Committed.Infos();

        /// <summary>Where each line comes from (path, locator, line number); null for a library line, an unknown id,
        /// or a STALE hit: a line of a document replaced or deleted since the search ran (a replaced document gets a
        /// new number, so its old line ids never resolve to the new version; see <see cref="IsStale"/>: the file
        /// changed, search again).</summary>
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) => UserSpaceIndexSet.Sources(new[] { this }, lineIds);

        /// <summary>True for a hit of the user range whose <see cref="LineSources"/> entry is null: its document was
        /// replaced or deleted after the search ran (the app shows "the file changed, search again"), not an error.</summary>
        public static bool IsStale(long lineId, UserLineSource? source) => source == null && IsUserId(lineId);

        /// <summary>The stored text of each line; null for a line without one (a library line, an unknown id, or a
        /// document put with <c>storeText: false</c>: the host reads that text by locator).</summary>
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) => UserSpaceIndexSet.Texts(new[] { this }, lineIds);

        /// <summary>Attaches <paramref name="users"/> to <paramref name="library"/> as its peers (replacing the
        /// earlier set; empty detaches): a search of the library then reads them too
        /// (<see cref="SearchOptions.Sources"/>). No document may be in two of them.</summary>
        public static void AttachTo(SeforimIndex library, IReadOnlyList<UserSpaceIndex> users)
        {
            UserSpaceIndexSet.CheckDisjoint(users);
            library.AttachPeers(users.Select(u => u.Shared).ToList());
        }

        public void Dispose()
        {
            DocumentNumberPool.Drop(Uid);
            _shared.Dispose();
        }
    }

    /// <summary>
    /// Several user indexes searched as ONE index: the union of their segments, so every option, cap,
    /// filter, count and BM25 statistic is global. No library is needed. The first index leads the set (the
    /// others are attached to it as peers); a set is fixed, build a new one when a folder is added or
    /// removed. It does not own its indexes. A document may be in only one index of a set.
    /// </summary>
    public sealed class UserSpaceIndexSet
    {
        public UserSpaceIndexSet(IReadOnlyList<UserSpaceIndex> indexes)
        {
            if (indexes == null) throw new ArgumentNullException(nameof(indexes));
            if (indexes.Count == 0) throw new ArgumentException("a set needs at least one user index", nameof(indexes));
            CheckDisjoint(indexes);
            Indexes = indexes;
            indexes[0].Index.AttachPeers(indexes.Skip(1).Select(u => u.Shared).ToList());
        }

        /// <summary>The user indexes searched together.</summary>
        public IReadOnlyList<UserSpaceIndex> Indexes { get; }

        /// <summary>The set as an index: search, counts, snippet sessions. Owned by the lead user index.</summary>
        public SeforimIndex Index => Indexes[0].Index;

        /// <summary>Every document of the set, by internal book id.</summary>
        public IReadOnlyList<UserDocumentInfo> Documents() =>
            Indexes.SelectMany(i => i.Committed.Infos()).OrderBy(d => d.BookId).ToList();

        /// <summary>Path, locator and line number of each line (null for an unknown id or a stale hit, see
        /// <see cref="UserSpaceIndex.IsStale"/>).</summary>
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) => Sources(Indexes, lineIds);

        /// <summary>The stored text of each line (null where <see cref="UserLineSource.Stored"/> is false).</summary>
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) => Texts(Indexes, lineIds);

        /// <summary>The book ids of the documents under these paths (folders or files, whole path segments,
        /// <c>\</c> or <c>/</c>; an empty path = every document): the search filter
        /// <see cref="SearchOptions.Books"/> of a path filter.</summary>
        public List<long> BooksUnder(IEnumerable<string> prefixes) => BooksUnder(Indexes, prefixes);

        /// <summary><see cref="BooksUnder(IEnumerable{string})"/> over any indexes.</summary>
        public static List<long> BooksUnder(IEnumerable<UserSpaceIndex> indexes, IEnumerable<string> prefixes)
        {
            var books = new SortedSet<long>();
            var list = prefixes.ToList();
            foreach (var ix in indexes)
                foreach (var p in list)
                    foreach (long b in ix.Committed.BooksUnder(p)) books.Add(b);
            return books.ToList();
        }

        internal static IReadOnlyList<UserLineSource?> Sources(IReadOnlyList<UserSpaceIndex> indexes, IReadOnlyList<long> lineIds)
        {
            var result = new List<UserLineSource?>(lineIds.Count);
            foreach (long id in lineIds)
            {
                UserLineSource? found = null;
                foreach (var ix in indexes)
                    if ((found = ix.Committed.Resolve(id)) != null) break;
                result.Add(found);
            }
            return result;
        }

        internal static IReadOnlyList<string?> Texts(IReadOnlyList<UserSpaceIndex> indexes, IReadOnlyList<long> lineIds)
        {
            var result = new string?[lineIds.Count];
            var byIndex = new Dictionary<UserSpaceIndex, List<int>>();
            for (int i = 0; i < lineIds.Count; i++)
                foreach (var ix in indexes)
                {
                    var s = ix.Committed.Resolve(lineIds[i]);
                    if (s == null) continue;
                    if (s.Stored)
                    {
                        if (!byIndex.TryGetValue(ix, out var at)) byIndex[ix] = at = new List<int>();
                        at.Add(i);
                    }
                    break;
                }
            foreach (var kv in byIndex)
            {
                var texts = kv.Key.Index.StoredTexts(UserSpaceIndex.TextField, kv.Value.Select(i => lineIds[i]).ToList());
                for (int k = 0; k < kv.Value.Count; k++) result[kv.Value[k]] = texts[k];
            }
            return result;
        }

        /// <summary>No document is in two of the indexes (the same path, or two paths sharing a number: one
        /// was written while the other index was closed; re-put one of them, it then gets a free number).</summary>
        internal static void CheckDisjoint(IReadOnlyList<UserSpaceIndex> indexes)
        {
            var seen = new Dictionary<long, string>();
            var distinct = new HashSet<UserSpaceIndex>();
            foreach (var ix in indexes)
            {
                if (!distinct.Add(ix)) continue;
                foreach (var kv in ix.Committed.Docs)
                {
                    if (seen.TryGetValue(kv.Value.No, out var other))
                        throw new SeforimEngineException(other == kv.Key
                            ? $"the document {kv.Key} is in two of the attached user indexes"
                            : $"the documents {other} and {kv.Key} share one document number (written while the other index was closed): re-put one of them, it then gets a free number");
                    seen[kv.Value.No] = kv.Key;
                }
            }
        }
    }

    /// <summary>
    /// A user index's writer: documents by path, each one book (deleted and re-added on a re-put), their
    /// registry committed atomically with the lines (the index's commit payload). Not thread-safe.
    /// </summary>
    public sealed class UserSpaceWriter : IDisposable
    {
        private readonly UserSpaceIndex _index;
        private Registry _reg;
        private string? _open;
        private bool _dirty;

        internal UserSpaceWriter(UserSpaceIndex index, SeforimIndexWriter writer)
        {
            _index = index;
            Writer = writer;
            _reg = index.Committed.Copy();
        }

        /// <summary>The engine writer (FM sidecar, merges). Add lines only through this object.</summary>
        public SeforimIndexWriter Writer { get; }

        /// <summary>Adds or replaces the document at <paramref name="path"/> (visible after <see cref="Commit"/>).
        /// <paramref name="stamp"/> is the host's change stamp (<see cref="UserDocumentInfo.Stamp"/>);
        /// <paramref name="storeText"/> false indexes the text without keeping it (the host reads it from the file
        /// by locator). Returns the internal book id (a new one when it replaces). A refused put leaves the writer
        /// with no open document (<see cref="Rollback"/> drops what was queued).</summary>
        public long PutDocument(string path, string stamp, IReadOnlyList<UserDocumentLine> lines, bool storeText = true)
        {
            CheckLines(0, lines);
            long book = BeginDocument(path, stamp, storeText);
            try
            {
                AddDocumentLines(lines);
                EndDocument();
            }
            catch
            {
                _open = null;
                throw;
            }
            return book;
        }

        /// <summary>Begins a STREAMED put of the document at <paramref name="path"/>: the same result as
        /// <see cref="PutDocument"/>, its lines fed by <see cref="AddDocumentLines"/> in batches and closed by
        /// <see cref="EndDocument"/>. Its number is settled and its old lines deleted here. One open document
        /// per writer: a begin, put, delete or commit while one is open throws. Returns the book id.</summary>
        public long BeginDocument(string path, string stamp, bool storeText = true)
        {
            NoOpenDocument();
            string key = UserSpaceIndex.NormalizePath(path ?? "");
            if (key.Length == 0) throw new SeforimEngineException("a document needs a path");
            var (no, old) = _reg.Put(key, stamp ?? "", storeText, (n, p) => DocumentNumberPool.Taken(n, p));
            _dirty = true;
            if (old.HasValue) Writer.DeleteBook(UserSpaceIndex.IdBase + old.Value);
            DocumentNumberPool.Add(_index.Uid, no, key);
            _open = key;
            return UserSpaceIndex.IdBase + no;
        }

        /// <summary>Adds the next lines of the open document; line indexes (and so
        /// <see cref="UserDocumentLine.ScopeKey"/>) continue over the whole document. A batch is checked whole
        /// first (an error adds none). Returns the document's line count so far.</summary>
        public long AddDocumentLines(IReadOnlyList<UserDocumentLine> batch)
        {
            string key = _open ?? throw new InvalidOperationException("no open document: BeginDocument first");
            var e = _reg.Docs[key];
            long first = e.Lines;
            CheckLines(first, batch);
            string facet = key.StartsWith("/", StringComparison.Ordinal) ? key : "/" + key;
            var docs = new List<LineDocument>(batch.Count);
            for (int i = 0; i < batch.Count; i++)
            {
                var l = batch[i];
                long id = UserSpaceIndex.LineId(e.No, first + i);
                var values = new List<KeyValuePair<string, string>> { new KeyValuePair<string, string>(UserSpaceIndex.PathField, facet) };
                if (e.Stored) values.Add(new KeyValuePair<string, string>(UserSpaceIndex.TextField, l.Text ?? ""));
                docs.Add(new LineDocument
                {
                    LineId = id, Position = id, BookId = UserSpaceIndex.IdBase + e.No, Text = l.Text ?? "",
                    ScopeKey = l.ScopeKey.HasValue ? UserSpaceIndex.LineId(e.No, l.ScopeKey.Value) : id,
                    NoCross = l.NoCross, Values = values,
                });
            }
            if (docs.Count > 0) Writer.AddLines(docs);
            // the registry counts the batch once every line is queued
            for (int i = 0; i < batch.Count; i++)
                if (e.Loc.Count == 0 || e.Loc[e.Loc.Count - 1].Locator != batch[i].Locator
                    || e.Loc[e.Loc.Count - 1].Reference != batch[i].Reference)
                    e.Loc.Add((first + i, batch[i].Locator, batch[i].Reference));
            e.Lines = first + batch.Count;
            return e.Lines;
        }

        /// <summary>Ends the open document (visible after <see cref="Commit"/>); returns its line count.</summary>
        public long EndDocument()
        {
            string key = _open ?? throw new InvalidOperationException("no open document: BeginDocument first");
            _open = null;
            return _reg.Docs[key].Lines;
        }

        /// <summary>Deletes the documents at these paths (unknown paths are skipped); returns how many were
        /// indexed. Visible after <see cref="Commit"/>.</summary>
        public int DeleteDocuments(IEnumerable<string> paths)
        {
            NoOpenDocument();
            var gone = new List<long>();
            foreach (var p in paths)
            {
                var no = _reg.Remove(UserSpaceIndex.NormalizePath(p ?? ""));
                if (no.HasValue) gone.Add(no.Value);
            }
            if (gone.Count > 0) _dirty = true;
            foreach (long no in gone) Writer.DeleteBook(UserSpaceIndex.IdBase + no);
            return gone.Count;
        }

        /// <summary>Commits the lines with the documents registry (one atomic commit).</summary>
        public void Commit()
        {
            NoOpenDocument();
            Writer.Commit(_reg.ToJson());
            _index.Committed = _reg.Copy();
            DocumentNumberPool.Sync(_index.Uid, _index.Committed);
            _dirty = false;
        }

        /// <summary>Drops everything queued since the last commit.</summary>
        public void Rollback()
        {
            try { Writer.Rollback(); }
            finally
            {
                _reg = _index.Committed.Copy();
                _open = null;
                DocumentNumberPool.Sync(_index.Uid, _index.Committed);
                _dirty = false;
            }
        }

        /// <summary>Merges the index into one segment (keeping the last commit) and closes the writer.</summary>
        public void MergeAndClose()
        {
            NoOpenDocument();
            if (_dirty) Commit();
            Writer.MergeAndClose();
        }

        /// <summary>Closes the writer, discarding anything uncommitted.</summary>
        public void Dispose()
        {
            if (_dirty) DocumentNumberPool.Sync(_index.Uid, _index.Committed);
            Writer.Dispose();
        }

        private void NoOpenDocument()
        {
            if (_open != null)
                throw new SeforimEngineException($"the document {_open} is open: EndDocument first (one open document per writer)");
        }

        /// <summary>A document holds fewer than 2^LineBits lines; each scope key is at most its line's index.</summary>
        private static void CheckLines(long first, IReadOnlyList<UserDocumentLine> lines)
        {
            if (first + lines.Count >= 1L << UserSpaceIndex.LineBits)
                throw new SeforimEngineException($"a document has at most {(1L << UserSpaceIndex.LineBits) - 1} lines");
            for (int i = 0; i < lines.Count; i++)
                if (lines[i].ScopeKey is long k && (k < 0 || k > first + i))
                    throw new SeforimEngineException($"document line {first + i}: scope key {k} is after the line (it is the index of the line opening its scope)");
        }
    }

    /// <summary>The documents registry of a user index (its commit payload, JSON).</summary>
    internal sealed class Registry
    {
        internal sealed class Entry
        {
            public bool Stored = true;
            public long No;
            public string Stamp = "";
            public long Lines;
            /// <summary>Locator runs (first line, locator, the host's reference or null), ascending.</summary>
            public List<(long First, long Locator, string? Reference)> Loc = new List<(long, long, string?)>();

            /// <summary>The locator of the run holding <paramref name="line"/> (0 before the first run): a binary
            /// search, since a FastDocView document has a run per paragraph and every hit asks.</summary>
            public long LocatorOf(long line) => RunOf(line)?.Locator ?? 0;

            /// <summary>The reference of the run holding <paramref name="line"/> (null before the first run).</summary>
            public string? ReferenceOf(long line) => RunOf(line)?.Reference;

            private (long First, long Locator, string? Reference)? RunOf(long line)
            {
                // the first run starting after the line; the one before it holds the line
                int lo = 0, hi = Loc.Count;
                while (lo < hi)
                {
                    int mid = lo + (hi - lo) / 2;
                    if (Loc[mid].First <= line) lo = mid + 1; else hi = mid;
                }
                return lo == 0 ? null : Loc[lo - 1];
            }

            public Entry Copy() => new Entry { Stored = Stored, No = No, Stamp = Stamp, Lines = Lines, Loc = new List<(long, long, string?)>(Loc) };
        }

        public readonly SortedDictionary<string, Entry> Docs = new SortedDictionary<string, Entry>(StringComparer.Ordinal);
        private readonly Dictionary<long, string> _byNo = new Dictionary<long, string>();

        /// <summary>The registry in a commit payload (null = empty). Anything else is an older layout.</summary>
        public static Registry Parse(string? payload)
        {
            var r = new Registry();
            if (string.IsNullOrEmpty(payload)) return r;
            try
            {
                using var doc = JsonDocument.Parse(payload!);
                var docs = doc.RootElement.GetProperty("docs");
                foreach (var d in docs.EnumerateObject())
                {
                    var v = d.Value;
                    var e = new Entry
                    {
                        Stored = !v.TryGetProperty("stored", out var st) || st.GetBoolean(),
                        No = v.GetProperty("no").GetInt64(),
                        Stamp = v.GetProperty("stamp").GetString() ?? "",
                        Lines = v.GetProperty("lines").GetInt64(),
                    };
                    // a run's reference is its optional third entry (registries before it have two)
                    foreach (var run in v.GetProperty("loc").EnumerateArray())
                        e.Loc.Add((run[0].GetInt64(), run[1].GetInt64(), run.GetArrayLength() > 2 ? run[2].GetString() : null));
                    r.Docs[d.Name] = e;
                    r._byNo[e.No] = d.Name;
                }
            }
            catch (Exception ex) when (ex is JsonException || ex is KeyNotFoundException || ex is InvalidOperationException || ex is FormatException)
            {
                throw new SeforimEngineException(SeforimEngineException.NeedsRebuildPrefix + "the user index's documents registry is of an older layout", EngineErrorKind.NeedsRebuild);
            }
            return r;
        }

        public string ToJson()
        {
            using var ms = new MemoryStream();
            using (var w = new Utf8JsonWriter(ms))
            {
                w.WriteStartObject();
                w.WriteStartObject("docs");
                foreach (var kv in Docs)
                {
                    w.WriteStartObject(kv.Key);
                    w.WriteBoolean("stored", kv.Value.Stored);
                    w.WriteNumber("no", kv.Value.No);
                    w.WriteString("stamp", kv.Value.Stamp);
                    w.WriteNumber("lines", kv.Value.Lines);
                    w.WriteStartArray("loc");
                    foreach (var r in kv.Value.Loc)
                    {
                        w.WriteStartArray();
                        w.WriteNumberValue(r.First);
                        w.WriteNumberValue(r.Locator);
                        if (r.Reference != null) w.WriteStringValue(r.Reference);
                        w.WriteEndArray();
                    }
                    w.WriteEndArray();
                    w.WriteEndObject();
                }
                w.WriteEndObject();
                w.WriteEndObject();
            }
            return Encoding.UTF8.GetString(ms.ToArray());
        }

        public Registry Copy()
        {
            var r = new Registry();
            foreach (var kv in Docs)
            {
                r.Docs[kv.Key] = kv.Value.Copy();
                r._byNo[kv.Value.No] = kv.Key;
            }
            return r;
        }

        public List<UserDocumentInfo> Infos() =>
            Docs.Select(kv => new UserDocumentInfo
            {
                Path = kv.Key, Stamp = kv.Value.Stamp, BookId = UserSpaceIndex.IdBase + kv.Value.No,
                Lines = kv.Value.Lines, Stored = kv.Value.Stored,
            }).OrderBy(d => d.BookId).ToList();

        public UserLineSource? Resolve(long lineId)
        {
            if (!UserSpaceIndex.IsUserId(lineId)) return null;
            long rel = lineId - UserSpaceIndex.IdBase;
            long no = rel >> UserSpaceIndex.LineBits, line = rel & ((1L << UserSpaceIndex.LineBits) - 1);
            if (!_byNo.TryGetValue(no, out var key)) return null;
            var e = Docs[key];
            if (line >= e.Lines) return null;
            return new UserLineSource { Path = key, Locator = e.LocatorOf(line), Line = line, Stored = e.Stored, Reference = e.ReferenceOf(line) };
        }

        /// <summary>Records the document at <paramref name="path"/> (normalized) with no lines yet; returns its
        /// number and the number it had when it replaces one. The number comes from the path AND the stamp (issue
        /// #55 item 208), so a new version of a file has another number than the old one, also when the old one was
        /// deleted and committed first: a hit of a search opened before resolves to nothing (a stale hit, never the
        /// new version's line). A replaced document never keeps its number, whatever the stamp. The number is salted
        /// until it is free here and, through <paramref name="taken"/>, in every other open user index.</summary>
        public (long No, long? Old) Put(string path, string stamp, bool stored, Func<long, string, bool> taken)
        {
            long? old = Docs.TryGetValue(path, out var was) ? was.No : (long?)null;
            long no;
            ulong salt = 0;
            while (true)
            {
                no = UserSpaceIndex.DocNumber(path, stamp, salt);
                if (no != old && !_byNo.ContainsKey(no) && !taken(no, path)) break;
                if (++salt > 100_000) throw new SeforimEngineException("no free document number for this path");
            }
            if (old.HasValue) _byNo.Remove(old.Value);
            Docs[path] = new Entry { Stored = stored, No = no, Stamp = stamp, Lines = 0 };
            _byNo[no] = path;
            return (no, old);
        }

        /// <summary>The book ids of the documents under <paramref name="prefix"/> (a folder or a file path,
        /// whole segments; empty = every document).</summary>
        public IEnumerable<long> BooksUnder(string prefix)
        {
            string p = UserSpaceIndex.NormalizePath(prefix ?? "");
            foreach (var kv in Docs)
                if (p.Length == 0 || kv.Key == p || (kv.Key.StartsWith(p, StringComparison.Ordinal) && kv.Key[p.Length] == '/'))
                    yield return UserSpaceIndex.IdBase + kv.Value.No;
        }

        public long? Remove(string path)
        {
            if (!Docs.TryGetValue(path, out var e)) return null;
            Docs.Remove(path);
            _byNo.Remove(e.No);
            return e.No;
        }
    }

    /// <summary>The document numbers of every user index open in this process, so a put picks a number free
    /// across ALL of them: a collision between indexes searched together never reaches the host. (An index
    /// written while the others were closed can still collide; a re-put then picks a free number.)</summary>
    internal static class DocumentNumberPool
    {
        private static readonly object Gate = new object();
        private static long _nextUid = 1;
        private static readonly Dictionary<long, List<(long Uid, string Path)>> Pool = new Dictionary<long, List<(long, string)>>();
        /// <summary>The numbers each open index holds in <see cref="Pool"/>: a sync or drop of one
        /// index touches its own numbers only, not those of every open index (issue #55 item 209).</summary>
        private static readonly Dictionary<long, HashSet<long>> ByUid = new Dictionary<long, HashSet<long>>();

        public static long Register(UserSpaceIndex index)
        {
            lock (Gate)
            {
                long uid = _nextUid++;
                SyncLocked(uid, index.Committed);
                return uid;
            }
        }

        /// <summary>True when another document (a different path) of any open index has <paramref name="no"/>.</summary>
        public static bool Taken(long no, string path)
        {
            lock (Gate) return Pool.TryGetValue(no, out var v) && v.Any(e => e.Path != path);
        }

        public static void Add(long uid, long no, string path)
        {
            lock (Gate)
            {
                if (!Pool.TryGetValue(no, out var v)) Pool[no] = v = new List<(long, string)>();
                if (!v.Any(e => e.Uid == uid && e.Path == path)) v.Add((uid, path));
                Held(uid).Add(no);
            }
        }

        private static HashSet<long> Held(long uid)
        {
            if (!ByUid.TryGetValue(uid, out var held)) ByUid[uid] = held = new HashSet<long>();
            return held;
        }

        /// <summary>Replaces everything <paramref name="uid"/> holds with the registry's documents.</summary>
        public static void Sync(long uid, Registry reg)
        {
            lock (Gate) SyncLocked(uid, reg);
        }

        public static void Drop(long uid)
        {
            lock (Gate) DropLocked(uid);
        }

        private static void SyncLocked(long uid, Registry reg)
        {
            DropLocked(uid);
            var held = Held(uid);
            foreach (var kv in reg.Docs)
            {
                if (!Pool.TryGetValue(kv.Value.No, out var v)) Pool[kv.Value.No] = v = new List<(long, string)>();
                v.Add((uid, kv.Key));
                held.Add(kv.Value.No);
            }
        }

        private static void DropLocked(long uid)
        {
            if (!ByUid.TryGetValue(uid, out var held)) return;
            ByUid.Remove(uid);
            foreach (long no in held)
            {
                if (!Pool.TryGetValue(no, out var v)) continue;
                v.RemoveAll(e => e.Uid == uid);
                if (v.Count == 0) Pool.Remove(no);
            }
        }
    }
}
