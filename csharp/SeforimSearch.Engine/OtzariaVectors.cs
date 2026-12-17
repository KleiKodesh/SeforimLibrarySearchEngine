using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using SeforimSearch.Engine.Native;

namespace SeforimSearch.Engine
{
    /// <summary>A <c>line_note</c> row of a host row (Otzaria's semantic read of a line
    /// with its notes): <see cref="LineIndex"/> = the row's database <c>lineIndex</c>.</summary>
    public sealed class VectorRowNote
    {
        public long LineIndex { get; set; }
        public long CharPos { get; set; } = -1;
        public bool HasMarker { get; set; }
        /// <summary>The body as stored (zstd decoded), a leading BOM kept.</summary>
        public string Body { get; set; } = "";
    }

    /// <summary>One host row: a line's raw content as stored (zstd decoded, never through a
    /// string round trip; empty for NULL) and its notes.</summary>
    public sealed class VectorRow
    {
        public long LineId { get; set; }
        public byte[] Content { get; set; } = Array.Empty<byte>();
        public IList<VectorRowNote> Notes { get; set; } = Array.Empty<VectorRowNote>();
    }

    public sealed class OtzariaSemanticHit
    {
        public long LineId { get; set; }
        public long BookId { get; set; }
        public double Score { get; set; }
        public long Chunk { get; set; }
    }

    public sealed class OtzariaSemanticResult
    {
        public List<OtzariaSemanticHit> Hits { get; } = new List<OtzariaSemanticHit>();
        /// <summary>Not empty: no hits yet; feed these rows (<see cref="SeforimIndex.AddVectorRows"/>) and search again.</summary>
        public List<long> NeedRows { get; } = new List<long>();
        public long Vectors { get; set; }
        public long Unmapped { get; set; }
    }

    public sealed class OtzariaSemanticOptions
    {
        public int K { get; set; } = 10;
        /// <summary>Null = the whole library; else these books' vectors only.</summary>
        public ICollection<long>? Books { get; set; }
        /// <summary>0 = half the cores, at most 8.</summary>
        public int Threads { get; set; }
    }

    // Otzaria's own vector set (<c>%APPDATA%\otzaria\vectors</c>) searched with the query
    // vector of Otzaria's model, resolved to lines through the index's chunk_key column.
    public sealed unsafe partial class SeforimIndex
    {
        /// <summary>Opens Otzaria's vector set read-only; returns its info JSON.</summary>
        public string OpenVectors(string path)
        {
            byte[] p = Interop.ToUtf8(path);
            fixed (byte* pp = p)
                return DocsWire.ToJson(Wire.Take(NativeMethods.se_vectors_open(_handle, pp, (UIntPtr)p.Length), true));
        }

        public void CloseVectors() => Interop.Check(NativeMethods.se_vectors_close(_handle));

        /// <summary>The library database changed: texts read from it are dropped.</summary>
        public void VectorsLibraryChanged() => Interop.Check(NativeMethods.se_vectors_library_changed(_handle));

        /// <summary>The open set's info JSON, "null" when none is open.</summary>
        public string VectorsInfoJson() => DocsWire.ToJson(Wire.Take(NativeMethods.se_vectors_info(_handle), true));

        /// <summary>Rows a search asked for (<see cref="OtzariaSemanticResult.NeedRows"/>).</summary>
        public void AddVectorRows(IList<VectorRow> rows)
        {
            if (rows == null) throw new ArgumentNullException(nameof(rows));
            RowArgs(rows, (ids, n, c, cl, off, notes, nl) => NativeMethods.se_vectors_add_rows(_handle, ids, n, c, cl, off, notes, nl));
        }

        /// <summary>Semantic search like Otzaria: an exact scan of the open set's vectors.</summary>
        public OtzariaSemanticResult SemanticSearch(float[] query, OtzariaSemanticOptions? options = null)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            options ??= new OtzariaSemanticOptions();
            var sb = new StringBuilder("{\"k\":").Append(options.K.ToString(CultureInfo.InvariantCulture));
            sb.Append(",\"threads\":").Append(options.Threads.ToString(CultureInfo.InvariantCulture));
            if (options.Books != null)
            {
                sb.Append(",\"books\":[");
                bool first = true;
                foreach (long b in options.Books) { if (!first) sb.Append(','); first = false; sb.Append(b.ToString(CultureInfo.InvariantCulture)); }
                sb.Append(']');
            }
            sb.Append('}');
            byte[] req = DocsWire.Request(sb.ToString());
            object? raw;
            fixed (float* q = query)
            fixed (byte* r = req)
                raw = Wire.Take(NativeMethods.se_semantic_search(_handle, q, (UIntPtr)query.Length, r, (UIntPtr)req.Length, IntPtr.Zero), true);
            var obj = (Dictionary<string, object?>)raw!;
            var result = new OtzariaSemanticResult
            {
                Vectors = obj.TryGetValue("vectors", out var v) && v != null ? Json.ToLong(v) : 0,
                Unmapped = obj.TryGetValue("unmapped", out var u) && u != null ? Json.ToLong(u) : 0,
            };
            foreach (object? o in (List<object?>)obj["hits"]!)
            {
                var h = (Dictionary<string, object?>)o!;
                result.Hits.Add(new OtzariaSemanticHit
                {
                    LineId = Json.ToLong(h["line_id"]),
                    BookId = Json.ToLong(h["book_id"]),
                    Score = h["score"] is long l ? l : (double)h["score"]!,
                    Chunk = h.TryGetValue("chunk", out var c) && c != null ? Json.ToLong(c) : 0,
                });
            }
            if (obj.TryGetValue("need_rows", out var need) && need is List<object?> list)
                foreach (object? id in list) result.NeedRows.Add(Json.ToLong(id));
            return result;
        }

        /// <summary>Installs a downloaded, verified vector release into Otzaria's set directory as
        /// Otzaria does (a base starts a new generation, a delta applies to the current one).
        /// <paramref name="segment"/>: the <c>.oxv</c> or <c>.oxv.zst</c>; <paramref name="manifestJson"/>:
        /// its release manifest; <paramref name="publishedSha256"/>: the manifest's published SHA-256
        /// (null = none); <paramref name="modelJson"/>: the query model's model.json the release must be of.
        /// Returns the report JSON.</summary>
        public static string InstallVectors(string setDir, string segment, string manifestJson, string? publishedSha256,
                                            string? modelJson, System.Threading.CancellationToken ct = default)
        {
            NativeAbi.EnsureLoaded();
            byte[] d = Interop.ToUtf8(setDir), sg = Interop.ToUtf8(segment), m = Interop.ToUtf8(manifestJson);
            byte[] ps = Interop.ToUtf8(publishedSha256 ?? ""), mj = Interop.ToUtf8(modelJson ?? "");
            CancelTokenHandle? token = ct.CanBeCanceled ? NativeMethods.se_cancel_token_new() : null;
            try
            {
                using var registration = token is null ? default
                    : ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
                fixed (byte* dp = d) fixed (byte* sp = sg) fixed (byte* mp = m) fixed (byte* pp = ps) fixed (byte* jp = mj)
                    return DocsWire.ToJson(Wire.Take(NativeMethods.se_vectors_install(dp, (UIntPtr)d.Length, sp, (UIntPtr)sg.Length, mp, (UIntPtr)m.Length,
                        pp, (UIntPtr)ps.Length, jp, (UIntPtr)mj.Length, token?.DangerousGetHandle() ?? IntPtr.Zero), true));
            }
            finally { token?.Dispose(); }
        }

        /// <summary>Compacts the vector set at <paramref name="setDir"/> when the policy asks, as Otzaria's
        /// sidecar does after deltas. <paramref name="policyJson"/>: null = the sidecar's defaults. Records
        /// are kept as they are (no live library). Returns the report JSON.</summary>
        public static string CompactVectors(string setDir, string? policyJson, System.Threading.CancellationToken ct = default)
        {
            NativeAbi.EnsureLoaded();
            byte[] d = Interop.ToUtf8(setDir), p = Interop.ToUtf8(policyJson ?? "");
            CancelTokenHandle? token = ct.CanBeCanceled ? NativeMethods.se_cancel_token_new() : null;
            try
            {
                using var registration = token is null ? default
                    : ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
                fixed (byte* dp = d) fixed (byte* pp = p)
                    return DocsWire.ToJson(Wire.Take(NativeMethods.se_vectors_compact(dp, (UIntPtr)d.Length, pp, (UIntPtr)p.Length,
                        token?.DangerousGetHandle() ?? IntPtr.Zero, IntPtr.Zero), true));
            }
            finally { token?.Dispose(); }
        }

        /// <summary>The installed set's info JSON (identity, library version, segments, needs_compaction),
        /// read from the directory without opening it.</summary>
        public static string VectorsDirInfo(string setDir)
        {
            NativeAbi.EnsureLoaded();
            byte[] d = Interop.ToUtf8(setDir);
            fixed (byte* dp = d)
                return DocsWire.ToJson(Wire.Take(NativeMethods.se_vectors_dir_info(dp, (UIntPtr)d.Length), true));
        }

        internal delegate int RowCall(ulong* ids, UIntPtr count, byte* content, UIntPtr contentLen, ulong* offsets, byte* notes, UIntPtr notesLen);

        /// <summary>Packs rows as the engine's row calls read them and makes the call.</summary>
        internal static void RowArgs(IList<VectorRow> rows, RowCall call)
        {
            var ids = new ulong[Math.Max(1, rows.Count)];
            var offsets = new ulong[rows.Count + 1];
            long total = 0;
            for (int i = 0; i < rows.Count; i++)
            {
                ids[i] = checked((ulong)rows[i].LineId);
                offsets[i] = (ulong)total;
                total += rows[i].Content.Length;
            }
            offsets[rows.Count] = (ulong)total;
            var content = new byte[Math.Max(1, total)];
            for (int i = 0; i < rows.Count; i++)
                Buffer.BlockCopy(rows[i].Content, 0, content, (int)offsets[i], rows[i].Content.Length);
            var sb = new StringBuilder("[");
            bool first = true;
            for (int i = 0; i < rows.Count; i++)
                foreach (var n in rows[i].Notes)
                {
                    if (!first) sb.Append(',');
                    first = false;
                    sb.Append("{\"row\":").Append(i.ToString(CultureInfo.InvariantCulture))
                      .Append(",\"line_index\":").Append(n.LineIndex.ToString(CultureInfo.InvariantCulture))
                      .Append(",\"char_pos\":").Append(n.CharPos.ToString(CultureInfo.InvariantCulture))
                      .Append(",\"has_marker\":").Append(n.HasMarker ? "true" : "false")
                      .Append(",\"body\":");
                    JsonString(sb, n.Body);
                    sb.Append('}');
                }
            sb.Append(']');
            byte[] notes = DocsWire.Request(sb.ToString());
            fixed (ulong* ip = ids)
            fixed (ulong* op = offsets)
            fixed (byte* cp = content)
            fixed (byte* np = notes)
                Interop.Check(call(ip, (UIntPtr)rows.Count, cp, (UIntPtr)total, op, np, (UIntPtr)notes.Length));
        }

        private static void JsonString(StringBuilder sb, string s)
        {
            sb.Append('"');
            foreach (char ch in s)
            {
                switch (ch)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    default:
                        if (ch < 0x20) sb.Append("\\u").Append(((int)ch).ToString("x4", CultureInfo.InvariantCulture));
                        else sb.Append(ch);
                        break;
                }
            }
            sb.Append('"');
        }
    }

    public sealed unsafe partial class SeforimIndexWriter
    {
        /// <summary>One book's Otzaria chunk keys (semantic resolver): its raw rows in
        /// <c>lineIndex, id</c> order with their notes. Call before the book's lines are added.</summary>
        public void BookChunkKeys(IList<VectorRow> rows)
        {
            if (rows == null) throw new ArgumentNullException(nameof(rows));
            SeforimIndex.RowArgs(rows, (ids, n, c, cl, off, notes, nl) => NativeMethods.se_writer_book_chunk_keys(_handle, ids, n, c, cl, off, notes, nl));
        }
    }
}
