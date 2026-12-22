using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using System.Threading;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>A documents index's schema, size and last commit payload.</summary>
    public sealed class DocumentsIndexInfo
    {
        /// <summary>The schema spec the index was created with, as JSON.</summary>
        public string SpecJson { get; set; } = "";
        public long NumDocs { get; set; }
        /// <summary>The last commit's payload (null = none).</summary>
        public string? Payload { get; set; }
    }

    /// <summary>A numeric column over all matches: <see cref="Counts"/>[i] = how many values
    /// match i has, <see cref="Values"/> = all the values in match order (u64 as is, i64 as its
    /// two's complement bits, f64 as its IEEE bits).</summary>
    public sealed class DocumentNumbers
    {
        public uint[] Counts { get; set; } = Array.Empty<uint>();
        public ulong[] Values { get; set; } = Array.Empty<ulong>();
    }

    /// <summary>The requested presence terms of a search as bit sets (see
    /// <see cref="DocumentMatches.Presence"/>).</summary>
    public sealed class DocumentPresence
    {
        /// <summary>u64 words per match: ceil(presence terms / 64); 0 when none were asked for.</summary>
        public int WordsPerMatch { get; set; }
        /// <summary>The bit sets, <see cref="WordsPerMatch"/> words per match in match order.</summary>
        public ulong[] Bits { get; set; } = Array.Empty<ulong>();

        /// <summary>Whether match <paramref name="match"/> holds presence term <paramref name="term"/>.</summary>
        public bool Holds(int match, int term)
            => (Bits[match * WordsPerMatch + (term >> 6)] >> (term & 63) & 1) != 0;
    }

    /// <summary>A requested term's positions over all matches: <see cref="Counts"/>[i] = how many
    /// times match i holds the term (0 = it does not), <see cref="Values"/> = the positions in
    /// match order, ascending per match. On a field without positions a match holding the term
    /// has the one position 0.</summary>
    public sealed class DocumentPositions
    {
        public uint[] Counts { get; set; } = Array.Empty<uint>();
        public uint[] Values { get; set; } = Array.Empty<uint>();
    }

    /// <summary>
    /// A generic documents index (engine/src/ffi.rs <c>se_docs_*</c>): an index over a schema the host
    /// declares, a query tree that names its fields, and every match with the columns, term
    /// positions and scores asked for. Schema specs, queries, requests and documents are JSON
    /// text built by the host; with <see cref="NativeAbi.UseMessagePack"/> on they are re-encoded
    /// as MessagePack before the call.
    /// </summary>
    public sealed unsafe class DocumentsIndex : IDisposable
    {
        private readonly DocsIndexHandle _handle;
        private DocumentsIndex(DocsIndexHandle handle) { _handle = handle; }

        internal DocsIndexHandle Handle => _handle;

        /// <summary>Creates a fresh index in <paramref name="directory"/>, WIPING it, with the schema
        /// <paramref name="schemaSpecJson"/>: <c>{"fields":[{"name","type","indexed","fast","stored",
        /// "positions","tokenizer"}],"roles":{role: field}}</c>. Types: u64, i64, f64, text, facet,
        /// bytes. Roles: key, sort (the index sort key), group, scope, flags, text.</summary>
        public static DocumentsIndex Create(string directory, string schemaSpecJson)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            if (schemaSpecJson == null) throw new ArgumentNullException(nameof(schemaSpecJson));
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            byte[] spec = DocsWire.Request(schemaSpecJson);
            fixed (byte* d = dir)
            fixed (byte* s = spec)
                return new DocumentsIndex(Interop.Check(
                    NativeMethods.se_docs_create(d, (UIntPtr)dir.Length, s, (UIntPtr)spec.Length)));
        }

        /// <summary>Opens an index with the schema it was created with.</summary>
        public static DocumentsIndex Open(string directory)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new DocumentsIndex(Interop.Check(NativeMethods.se_docs_open(d, (UIntPtr)dir.Length)));
        }

        /// <summary>Opens an index READ-ONLY (ABI 70), for a directory that belongs to another program:
        /// no writer (it throws), nothing written.</summary>
        public static DocumentsIndex OpenReadOnly(string directory)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            NativeAbi.EnsureLoaded();
            byte[] dir = Interop.ToUtf8(directory);
            fixed (byte* d = dir)
                return new DocumentsIndex(Interop.Check(NativeMethods.se_docs_open_ex(d, (UIntPtr)dir.Length, 1)));
        }

        /// <summary>The schema spec, the document count and the last commit's payload.</summary>
        public DocumentsIndexInfo Info()
        {
            var obj = (Dictionary<string, object?>)Wire.Take(NativeMethods.se_docs_info(_handle), true)!;
            obj.TryGetValue("payload", out object? payload);
            return new DocumentsIndexInfo
            {
                SpecJson = DocsWire.ToJson(obj["spec"]),
                NumDocs = Json.ToLong(obj["num_docs"]),
                Payload = payload as string,
            };
        }

        /// <summary>Shows the latest commit (another process's too) to the searches that start after it.</summary>
        public void Reload() => Interop.Check(NativeMethods.se_docs_reload(_handle));

        /// <summary>True when the last commit on disk is not this index's snapshot (cheap; reloads nothing).</summary>
        public bool Changed
        {
            get
            {
                int r = NativeMethods.se_docs_changed(_handle);
                if (r < 0) throw Interop.Fail(Interop.LastError());
                return r == 1;
            }
        }

        /// <summary>Reloads only when <see cref="Changed"/>; true when it did.</summary>
        public bool ReloadIfChanged()
        {
            int r = NativeMethods.se_docs_reload_if_changed(_handle);
            if (r < 0) throw Interop.Fail(Interop.LastError());
            return r == 1;
        }

        /// <summary>Opens the index's one writer. <paramref name="heapBytes"/> is the indexing memory
        /// budget (at least 15 MB per thread); <paramref name="threads"/> 0 = the engine's choice.</summary>
        public DocumentsWriter OpenWriter(long heapBytes, int threads = 0)
        {
            if (heapBytes < 0) throw new ArgumentOutOfRangeException(nameof(heapBytes));
            if (threads < 0) throw new ArgumentOutOfRangeException(nameof(threads));
            return new DocumentsWriter(Interop.Check(
                NativeMethods.se_docs_writer_open(_handle, (ulong)heapBytes, (uint)threads)));
        }

        /// <summary>Runs a query tree and returns EVERY match (no cap), in index order (segment, then
        /// document: the sort key's order inside a segment). Query nodes, by <c>"type"</c>: all;
        /// term {field, value}; terms {field, values}; prefix {field, value}; wildcard {field, pattern};
        /// regex {field, pattern}; fuzzy {field, value, distance, transposition, prefix, max_expansions,
        /// expansion_rank} (the last two optional: one cap over the whole index, kept by "edits" or by
        /// Lucene's "relative_similarity", which also drops terms of similarity 0 or less); range {field,
        /// min, max}; bool {must, should, must_not}; const {query, score}; boost {query, boost}.
        /// <paramref name="requestJson"/> (null / empty = nothing extra): <c>{"fast": [field],
        /// "positions": [{"field", "value"}], "presence": [{"field", "value"}], "flags": [query],
        /// "scores": bool}</c> (presence and flags: see <see cref="DocumentMatches.Presence"/> and
        /// <see cref="DocumentMatches.Flags"/>). Cancelling <paramref name="ct"/> stops the search
        /// (checked per segment and every 4096 docs) with <see cref="OperationCanceledException"/>.</summary>
        public DocumentMatches Search(string queryJson, string? requestJson = null, CancellationToken ct = default)
        {
            if (queryJson == null) throw new ArgumentNullException(nameof(queryJson));
            ct.ThrowIfCancellationRequested();
            byte[] query = DocsWire.Request(queryJson);
            byte[] request = string.IsNullOrWhiteSpace(requestJson) ? Array.Empty<byte>() : DocsWire.Request(requestJson!);
            CancelTokenHandle? token = ct.CanBeCanceled ? NativeMethods.se_cancel_token_new() : null;
            try
            {
                using var registration = token is null ? default
                    : ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
                DocsMatchesHandle handle;
                fixed (byte* q = query)
                fixed (byte* r = request)
                    handle = NativeMethods.se_docs_search(_handle, q, (UIntPtr)query.Length, r, (UIntPtr)request.Length,
                        token?.DangerousGetHandle() ?? IntPtr.Zero);
                return new DocumentMatches(this, Interop.Check(handle));
            }
            finally
            {
                token?.Dispose();
            }
        }

        /// <summary>A text field's terms starting with <paramref name="prefix"/>, in dictionary order,
        /// each with its document count (summed over segments; a deleted document counts until a
        /// merge). <paramref name="limit"/> 0 = all.</summary>
        public KeyValuePair<string, long>[] Terms(string field, string prefix = "", long limit = 0)
        {
            if (field == null) throw new ArgumentNullException(nameof(field));
            if (limit < 0) throw new ArgumentOutOfRangeException(nameof(limit));
            byte[] f = Interop.ToUtf8(field);
            byte[] p = Interop.ToUtf8(prefix);
            IntPtr raw;
            fixed (byte* fp = f)
            fixed (byte* pp = p)
                raw = NativeMethods.se_docs_terms(_handle, fp, (UIntPtr)f.Length, pp, (UIntPtr)p.Length, (ulong)limit);
            var list = (List<object?>)Wire.Take(raw, true)!;
            var result = new KeyValuePair<string, long>[list.Count];
            for (int i = 0; i < result.Length; i++)
            {
                var pair = (List<object?>)list[i]!;
                result[i] = new KeyValuePair<string, long>((string)pair[0]!, Json.ToLong(pair[1]));
            }
            return result;
        }

        /// <summary>Closes the index. Its writers and matches stay usable, except
        /// <see cref="DocumentMatches.Document"/>, which reads through the index.</summary>
        public void Dispose() => _handle.Dispose();
    }

    /// <summary>The one writer of a <see cref="DocumentsIndex"/>. Not thread safe.</summary>
    public sealed unsafe class DocumentsWriter : IDisposable
    {
        private readonly DocsWriterHandle _handle;
        internal DocumentsWriter(DocsWriterHandle handle) { _handle = handle; }

        /// <summary>Adds documents: a JSON array of <c>{field: value | [values]}</c>. Text: a string
        /// (the field's tokenizer splits it) or <c>{"text","tokens":[{"text","position"}]}</c>
        /// (tokenized by the host). Bytes: base64. Facet: <c>/a/b</c>. Returns how many were added;
        /// on an error the documents before the failing one stay added until a <see cref="Rollback"/>.</summary>
        public long Add(string docsJsonArray)
        {
            if (docsJsonArray == null) throw new ArgumentNullException(nameof(docsJsonArray));
            return AddWire(DocsWire.Request(docsJsonArray));
        }

        /// <summary>As <see cref="Add(string)"/>, from values: each document is its fields (a
        /// Dictionary), a value a string, bool, integer, double, byte[] (sent as base64), a nested
        /// dictionary (host tokens) or a sequence of values.</summary>
        public long Add(IEnumerable<IEnumerable<KeyValuePair<string, object?>>> documents)
        {
            if (documents == null) throw new ArgumentNullException(nameof(documents));
            var w = new WireWriter().BeginArray();
            foreach (var doc in documents) DocsWire.WriteValue(w, doc);
            return AddWire(w.End().ToBytes());
        }

        /// <summary>As <see cref="Add(string)"/>, from a compact <see cref="DocumentBatch"/>
        /// (each distinct string sent once): the same documents index alike, with far less to
        /// write and decode. The batch is left as is (call its Clear to reuse it).</summary>
        public long Add(DocumentBatch batch)
        {
            if (batch == null) throw new ArgumentNullException(nameof(batch));
            byte[] bytes = batch.ToBytes();
            fixed (byte* b = bytes)
            {
                long added = NativeMethods.se_docs_writer_add_batch(_handle, b, (UIntPtr)bytes.Length);
                if (added < 0) throw Interop.Fail(Interop.LastError());
                return added;
            }
        }

        private long AddWire(byte[] docs)
        {
            fixed (byte* d = docs)
            {
                long added = NativeMethods.se_docs_writer_add(_handle, d, (UIntPtr)docs.Length);
                if (added < 0) throw Interop.Fail(Interop.LastError());
                return added;
            }
        }

        /// <summary>Deletes every document matching the query tree (see
        /// <see cref="DocumentsIndex.Search"/>); <c>{"type":"all"}</c> deletes everything.</summary>
        public void Delete(string queryJson)
        {
            if (queryJson == null) throw new ArgumentNullException(nameof(queryJson));
            byte[] query = DocsWire.Request(queryJson);
            fixed (byte* q = query)
                Interop.Check(NativeMethods.se_docs_writer_delete(_handle, q, (UIntPtr)query.Length));
        }

        /// <summary>Commits (with an optional payload stored atomically with the commit) and shows
        /// the commit to new searches.</summary>
        public void Commit(string? payload = null)
        {
            if (payload == null)
            {
                Interop.Check(NativeMethods.se_docs_writer_commit(_handle, null, UIntPtr.Zero));
                return;
            }
            byte[] bytes = Interop.ToUtf8(payload);
            int length = bytes.Length;
            if (length == 0) bytes = new byte[1]; // a non-null pointer: an empty payload, not "no payload"
            fixed (byte* p = bytes)
                Interop.Check(NativeMethods.se_docs_writer_commit(_handle, p, (UIntPtr)length));
        }

        /// <summary>Drops everything added or deleted since the last commit.</summary>
        public void Rollback() => Interop.Check(NativeMethods.se_docs_writer_rollback(_handle));

        /// <summary>Merges the committed segments into one, purging deleted documents.</summary>
        public void Merge() => Interop.Check(NativeMethods.se_docs_writer_merge(_handle));

        /// <summary>Closes the writer (uncommitted changes are dropped).</summary>
        public void Dispose() => _handle.Dispose();
    }

    /// <summary>
    /// A documents search's matches, in index order. Columns are numbered by their index in the
    /// request's <c>fast</c>, terms by their index in the request's <c>positions</c>.
    /// </summary>
    public sealed unsafe class DocumentMatches : IDisposable
    {
        private readonly DocumentsIndex _index;
        private readonly DocsMatchesHandle _handle;
        private readonly int _count;

        internal DocumentMatches(DocumentsIndex index, DocsMatchesHandle handle)
        {
            _index = index;
            _handle = handle;
            try { _count = checked((int)NativeMethods.se_docs_matches_count(handle)); }
            catch { handle.Dispose(); throw; }
        }

        /// <summary>How many matches.</summary>
        public int Count => _count;

        /// <summary>Every match's address (for <see cref="Document"/>).</summary>
        public ulong[] Addresses()
        {
            var result = new ulong[_count];
            if (_count == 0) return result;
            ulong copied;
            fixed (ulong* p = result) copied = NativeMethods.se_docs_matches_addresses(_handle, p);
            if (copied != (ulong)_count) throw Interop.Fail(Interop.LastError());
            return result;
        }

        /// <summary>Every match's score; empty when the search ran without <c>"scores": true</c>.</summary>
        public float[] Scores()
        {
            if (_count == 0) return Array.Empty<float>();
            var result = new float[_count];
            ulong copied;
            fixed (float* p = result) copied = NativeMethods.se_docs_matches_scores(_handle, p);
            return copied == (ulong)_count ? result : Array.Empty<float>();
        }

        private void ColumnSize(int column, out int values, out int bytes)
        {
            if (column < 0) throw new ArgumentOutOfRangeException(nameof(column));
            Interop.Check(NativeMethods.se_docs_matches_column_size(_handle, (uint)column, out ulong v, out ulong b));
            values = checked((int)v);
            bytes = checked((int)b);
        }

        /// <summary>A numeric fast column (u64 / i64 / f64 field).</summary>
        public DocumentNumbers Numbers(int column)
        {
            ColumnSize(column, out int n, out _);
            var counts = new uint[_count];
            var values = new ulong[n];
            // An empty array pins as null: the engine writes nothing to an empty buffer.
            fixed (uint* c = counts)
            fixed (ulong* v = values)
                Interop.Check(NativeMethods.se_docs_matches_numbers(_handle, (uint)column, c, v));
            return new DocumentNumbers { Counts = counts, Values = values };
        }

        private void Blobs(int column, out uint[] counts, out uint[] lengths, out byte[] data)
        {
            ColumnSize(column, out int n, out int size);
            counts = new uint[_count];
            lengths = new uint[n];
            data = new byte[size];
            fixed (uint* c = counts)
            fixed (uint* l = lengths)
            fixed (byte* d = data)
                Interop.Check(NativeMethods.se_docs_matches_blobs(_handle, (uint)column, c, l, d));
        }

        /// <summary>A text fast column: each match's values.</summary>
        public string[][] Strings(int column)
        {
            Blobs(column, out uint[] counts, out uint[] lengths, out byte[] data);
            var result = new string[counts.Length][];
            int value = 0, offset = 0;
            for (int i = 0; i < counts.Length; i++)
            {
                var row = new string[counts[i]];
                for (int k = 0; k < row.Length; k++)
                {
                    int len = checked((int)lengths[value++]);
                    row[k] = Encoding.UTF8.GetString(data, offset, len);
                    offset += len;
                }
                result[i] = row;
            }
            return result;
        }

        /// <summary>A bytes (or text, as UTF-8) fast column: each match's values.</summary>
        public byte[][][] Bytes(int column)
        {
            Blobs(column, out uint[] counts, out uint[] lengths, out byte[] data);
            var result = new byte[counts.Length][][];
            int value = 0, offset = 0;
            for (int i = 0; i < counts.Length; i++)
            {
                var row = new byte[counts[i]][];
                for (int k = 0; k < row.Length; k++)
                {
                    int len = checked((int)lengths[value++]);
                    var blob = new byte[len];
                    Buffer.BlockCopy(data, offset, blob, 0, len);
                    offset += len;
                    row[k] = blob;
                }
                result[i] = row;
            }
            return result;
        }

        /// <summary>A requested term's positions per match.</summary>
        public DocumentPositions Positions(int term)
        {
            if (term < 0) throw new ArgumentOutOfRangeException(nameof(term));
            int n = checked((int)NativeMethods.se_docs_matches_positions_size(_handle, (uint)term));
            var counts = new uint[_count];
            var values = new uint[n];
            fixed (uint* c = counts)
            fixed (uint* v = values)
                Interop.Check(NativeMethods.se_docs_matches_positions(_handle, (uint)term, c, v));
            return new DocumentPositions { Counts = counts, Values = values };
        }

        /// <summary>The requested <c>presence</c> terms per match, as bit sets:
        /// <see cref="DocumentPresence.WordsPerMatch"/> u64 per match, in match order; term i (its
        /// index in the request's <c>presence</c>) is bit i % 64 of the match's word i / 64.</summary>
        public DocumentPresence Presence()
        {
            int words = checked((int)NativeMethods.se_docs_matches_presence_words(_handle));
            var bits = new ulong[checked(_count * words)];
            fixed (ulong* b = bits)
                Interop.Check(NativeMethods.se_docs_matches_presence(_handle, b));
            return new DocumentPresence { WordsPerMatch = words, Bits = bits };
        }

        /// <summary>The requested <c>flags</c> sub-queries per match, as bit sets laid out like
        /// <see cref="Presence"/>: query i (its index in the request's <c>flags</c>) is bit i % 64
        /// of the match's word i / 64, set when the match also matches that query.</summary>
        public DocumentPresence Flags()
        {
            int words = checked((int)NativeMethods.se_docs_matches_flag_words(_handle));
            var bits = new ulong[checked(_count * words)];
            fixed (ulong* b = bits)
                Interop.Check(NativeMethods.se_docs_matches_flags(_handle, b));
            return new DocumentPresence { WordsPerMatch = words, Bits = bits };
        }

        /// <summary>The stored fields of the match at <paramref name="address"/> (from
        /// <see cref="Addresses"/>), as JSON <c>{field: [values]}</c>, read from the view of the
        /// index its search ran on. Needs the index still open.</summary>
        public string Document(ulong address)
        {
            IntPtr raw = NativeMethods.se_docs_matches_document(_index.Handle, _handle, address);
            return Wire.MessagePack ? DocsWire.ToJson(Wire.Take(raw, true)) : Interop.TakeString(raw);
        }

        public void Dispose() => _handle.Dispose();
    }

    /// <summary>JSON text from the host into the process wire format, and results back to JSON text.</summary>
    internal static class DocsWire
    {
        /// <summary>A JSON request as the engine reads it: its UTF-8 bytes, or (wire format
        /// MessagePack) the same value re-encoded, integers kept exact over the whole i64 / u64 range.</summary>
        public static byte[] Request(string json)
        {
            if (!Wire.MessagePack) return Interop.ToUtf8(json);
            var w = new WireWriter(true);
            int i = 0;
            try
            {
                Value(json, ref i, w);
                SkipWs(json, ref i);
            }
            catch (IndexOutOfRangeException) { throw new FormatException("unexpected end of JSON"); }
            catch (ArgumentOutOfRangeException) { throw new FormatException("unexpected end of JSON"); }
            if (i != json.Length) throw new FormatException("trailing JSON");
            return w.ToBytes();
        }

        private static void SkipWs(string s, ref int i)
        {
            while (i < s.Length && char.IsWhiteSpace(s[i])) i++;
        }

        private static void Value(string s, ref int i, WireWriter w)
        {
            SkipWs(s, ref i);
            char c = s[i];
            if (c == '"') { w.String(Str(s, ref i)); return; }
            if (c == '{')
            {
                w.BeginObject();
                i++;
                SkipWs(s, ref i);
                if (s[i] == '}') { i++; w.End(); return; }
                while (true)
                {
                    SkipWs(s, ref i);
                    w.Name(Str(s, ref i));
                    SkipWs(s, ref i);
                    if (s[i] != ':') throw new FormatException("expected ':'");
                    i++;
                    Value(s, ref i, w);
                    SkipWs(s, ref i);
                    if (s[i] == ',') { i++; continue; }
                    if (s[i] == '}') { i++; w.End(); return; }
                    throw new FormatException("expected ',' or '}'");
                }
            }
            if (c == '[')
            {
                w.BeginArray();
                i++;
                SkipWs(s, ref i);
                if (s[i] == ']') { i++; w.End(); return; }
                while (true)
                {
                    Value(s, ref i, w);
                    SkipWs(s, ref i);
                    if (s[i] == ',') { i++; continue; }
                    if (s[i] == ']') { i++; w.End(); return; }
                    throw new FormatException("expected ',' or ']'");
                }
            }
            if (s.Length - i >= 4 && string.CompareOrdinal(s, i, "true", 0, 4) == 0) { i += 4; w.Bool(true); return; }
            if (s.Length - i >= 5 && string.CompareOrdinal(s, i, "false", 0, 5) == 0) { i += 5; w.Bool(false); return; }
            if (s.Length - i >= 4 && string.CompareOrdinal(s, i, "null", 0, 4) == 0) { i += 4; w.Null(); return; }
            int start = i;
            while (i < s.Length && "+-0123456789.eE".IndexOf(s[i]) >= 0) i++;
            if (i == start) throw new FormatException("unexpected character in JSON");
            string number = s.Substring(start, i - start);
            if (long.TryParse(number, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out long whole))
                w.Long(whole);
            else if (ulong.TryParse(number, NumberStyles.None, CultureInfo.InvariantCulture, out ulong big))
                w.ULong(big);
            else
                w.Double(double.Parse(number, NumberStyles.Float, CultureInfo.InvariantCulture));
        }

        private static string Str(string s, ref int i)
        {
            if (s[i] != '"') throw new FormatException("expected string");
            i++;
            var sb = new StringBuilder();
            while (s[i] != '"')
            {
                char c = s[i++];
                if (c != '\\') { sb.Append(c); continue; }
                char e = s[i++];
                switch (e)
                {
                    case '"': sb.Append('"'); break;
                    case '\\': sb.Append('\\'); break;
                    case '/': sb.Append('/'); break;
                    case 'b': sb.Append('\b'); break;
                    case 'f': sb.Append('\f'); break;
                    case 'n': sb.Append('\n'); break;
                    case 'r': sb.Append('\r'); break;
                    case 't': sb.Append('\t'); break;
                    case 'u':
                        sb.Append((char)int.Parse(s.Substring(i, 4), NumberStyles.HexNumber, CultureInfo.InvariantCulture));
                        i += 4;
                        break;
                    default: throw new FormatException("bad escape");
                }
            }
            i++;
            return sb.ToString();
        }

        /// <summary>A host value into a request: string, bool, null, integers, double, byte[]
        /// (base64), a string-keyed map, or a sequence.</summary>
        public static void WriteValue(WireWriter w, object? value)
        {
            switch (value)
            {
                case null: w.Null(); break;
                case string s: w.String(s); break;
                case bool b: w.Bool(b); break;
                case byte[] bytes: w.String(Convert.ToBase64String(bytes)); break;
                case ulong u: w.ULong(u); break;
                case long l: w.Long(l); break;
                case int n: w.Long(n); break;
                case uint n: w.Long(n); break;
                case short n: w.Long(n); break;
                case ushort n: w.Long(n); break;
                case byte n: w.Long(n); break;
                case sbyte n: w.Long(n); break;
                case double d: w.Double(d); break;
                case float f: w.Double(f); break;
                case IEnumerable<KeyValuePair<string, object?>> map:
                    w.BeginObject();
                    foreach (var pair in map) { w.Name(pair.Key); WriteValue(w, pair.Value); }
                    w.End();
                    break;
                case System.Collections.IEnumerable list:
                    w.BeginArray();
                    foreach (object? item in list) WriteValue(w, item);
                    w.End();
                    break;
                default:
                    throw new ArgumentException("unsupported document value type " + value.GetType().FullName);
            }
        }

        /// <summary>A parsed result (<see cref="Wire.Take"/>'s value model) as JSON text.</summary>
        public static string ToJson(object? value)
        {
            var sb = new StringBuilder();
            Append(sb, value);
            return sb.ToString();
        }

        private static void Append(StringBuilder sb, object? value)
        {
            switch (value)
            {
                case null: sb.Append("null"); break;
                case string s: Json.WriteString(sb, s); break;
                case bool b: sb.Append(b ? "true" : "false"); break;
                case long l: sb.Append(l.ToString(CultureInfo.InvariantCulture)); break;
                case ulong u: sb.Append(u.ToString(CultureInfo.InvariantCulture)); break;
                case double d:
                    if (d == Math.Floor(d) && Math.Abs(d) < 9007199254740992.0)
                        sb.Append(((long)d).ToString(CultureInfo.InvariantCulture));
                    else
                        sb.Append(d.ToString("G17", CultureInfo.InvariantCulture));
                    break;
                case Dictionary<string, object?> obj:
                    {
                        sb.Append('{');
                        bool first = true;
                        foreach (var pair in obj)
                        {
                            if (!first) sb.Append(',');
                            first = false;
                            Json.WriteString(sb, pair.Key);
                            sb.Append(':');
                            Append(sb, pair.Value);
                        }
                        sb.Append('}');
                        break;
                    }
                case List<object?> list:
                    sb.Append('[');
                    for (int i = 0; i < list.Count; i++)
                    {
                        if (i > 0) sb.Append(',');
                        Append(sb, list[i]);
                    }
                    sb.Append(']');
                    break;
                default:
                    throw new FormatException("unexpected result value " + value.GetType().FullName);
            }
        }
    }
}
