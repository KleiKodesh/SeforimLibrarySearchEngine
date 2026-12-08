using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using SeforimSearch.Engine.Native;

namespace SeforimSearch.Engine
{
    /// <summary>One k-NN hit: the vector's id and group (stored long fields), Lucene's score
    /// <c>(1 + cos) / 2</c> and the index of the field it was found in.</summary>
    public sealed class KnnHit
    {
        public long Id { get; set; }
        public long Group { get; set; }
        public float Score { get; set; }
        public int Field { get; set; }
    }

    /// <summary>The result of <see cref="VectorKnnIndex.Search"/>.</summary>
    public sealed class KnnResult
    {
        public List<KnnHit> Hits { get; set; } = new List<KnnHit>();
        /// <summary>A field's graph walk came back with fewer than k.</summary>
        public bool Short { get; set; }
    }

    /// <summary>Options of <see cref="VectorKnnIndex.Search"/> (Pardes's defaults).</summary>
    public sealed class KnnOptions
    {
        public int K { get; set; } = 150;
        /// <summary>Field indexes (order given to Open); null or empty = all.</summary>
        public IReadOnlyList<int>? Fields { get; set; }
        /// <summary>Only these groups (e.g. book ids); null = all, empty = none.</summary>
        public IReadOnlyCollection<long>? Groups { get; set; }
        public int ExactLimit { get; set; } = 100_000;
        public int ExactShare { get; set; } = 8;
    }

    /// <summary>A Lucene index of int8 vectors (e.g. Pardes's <c>pardes.vec.lucene</c>) searched
    /// as Lucene 10.5 searches it: results identical to Lucene's (ABI 53). Read-only; thread-safe.</summary>
    public sealed unsafe class VectorKnnIndex : IDisposable
    {
        private readonly KnnSetHandle _handle;
        private VectorKnnIndex(KnnSetHandle h) { _handle = h; }

        public static VectorKnnIndex Open(string directory, IReadOnlyList<string> vectorFields, string idField, string groupField)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            if (vectorFields == null) throw new ArgumentNullException(nameof(vectorFields));
            if (idField == null) throw new ArgumentNullException(nameof(idField));
            if (groupField == null) throw new ArgumentNullException(nameof(groupField));
            NativeAbi.EnsureLoaded();
            var sb = new StringBuilder("{\"vector_fields\":[");
            for (int i = 0; i < vectorFields.Count; i++) { if (i > 0) sb.Append(','); Json.WriteString(sb, vectorFields[i]); }
            sb.Append("],\"id_field\":"); Json.WriteString(sb, idField);
            sb.Append(",\"group_field\":"); Json.WriteString(sb, groupField); sb.Append('}');
            byte[] dir = Interop.ToUtf8(directory);
            byte[] req = DocsWire.Request(sb.ToString());
            fixed (byte* d = dir)
            fixed (byte* r = req)
                return new VectorKnnIndex(Interop.Check(NativeMethods.se_knn_open(d, (UIntPtr)dir.Length, r, (UIntPtr)req.Length)));
        }

        /// <summary>The set's facts as JSON: dims, fields, vectors, documents, user_data.</summary>
        public string InfoJson() => DocsWire.ToJson(Wire.Take(NativeMethods.se_knn_info(_handle), true));

        /// <summary>The k nearest vectors to the host's float query (quantized to int8 as Pardes does).</summary>
        public KnnResult Search(float[] query, KnnOptions? options = null)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            options ??= new KnnOptions();
            var sb = new StringBuilder("{\"k\":").Append(options.K.ToString(CultureInfo.InvariantCulture));
            sb.Append(",\"exact_limit\":").Append(options.ExactLimit.ToString(CultureInfo.InvariantCulture));
            sb.Append(",\"exact_share\":").Append(options.ExactShare.ToString(CultureInfo.InvariantCulture));
            if (options.Fields != null && options.Fields.Count > 0)
            {
                sb.Append(",\"fields\":[");
                for (int i = 0; i < options.Fields.Count; i++) { if (i > 0) sb.Append(','); sb.Append(options.Fields[i].ToString(CultureInfo.InvariantCulture)); }
                sb.Append(']');
            }
            if (options.Groups != null)
            {
                sb.Append(",\"groups\":[");
                bool first = true;
                foreach (long g in options.Groups) { if (!first) sb.Append(','); first = false; sb.Append(g.ToString(CultureInfo.InvariantCulture)); }
                sb.Append(']');
            }
            sb.Append('}');
            byte[] req = DocsWire.Request(sb.ToString());
            object? raw;
            fixed (float* q = query)
            fixed (byte* r = req)
                raw = Wire.Take(NativeMethods.se_knn_search(_handle, q, (UIntPtr)query.Length, r, (UIntPtr)req.Length), true);
            var obj = (Dictionary<string, object?>)raw!;
            var result = new KnnResult { Short = obj["short"] is bool b && b };
            foreach (object? o in (List<object?>)obj["hits"]!)
            {
                var h = (Dictionary<string, object?>)o!;
                result.Hits.Add(new KnnHit
                {
                    Id = Json.ToLong(h["id"]),
                    Group = Json.ToLong(h["group"]),
                    Score = (float)(h["score"] is long l ? l : (double)h["score"]!),
                    Field = (int)Json.ToLong(h["field"]),
                });
            }
            return result;
        }

        /// <summary>Reads the graph and vector pages once so the first searches need no disk
        /// reads; blocking, so call it on a background thread after Open. Returns bytes read.</summary>
        public long Prefetch() { long n = NativeMethods.se_knn_prefetch(_handle); if (n < 0) throw Interop.Fail(Interop.LastError()); return n; }

        public void Dispose() => _handle.Dispose();

    }
}
