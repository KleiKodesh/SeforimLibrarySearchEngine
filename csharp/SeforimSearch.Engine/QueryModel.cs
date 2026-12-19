using System;
using System.Collections;
using System.Collections.Generic;
using SeforimSearch.Engine.Native;

namespace SeforimSearch.Engine
{
    /// <summary>The semantic query model (ABI 58; queries only here, the passage role and batches are bound in Dart): a model folder with Otzaria's <c>model.json</c>
    /// or Pardes's <c>pardes-model.json</c>, its tokenizer and ONNX graph, turned into a query
    /// vector for <see cref="VectorKnnIndex.Search"/> or Otzaria's vector set. Thread-safe.</summary>
    public sealed unsafe class QueryModel : IDisposable
    {
        private readonly QueryModelHandle _handle;
        private QueryModel(QueryModelHandle h)
        {
            long d = NativeMethods.se_query_model_dims(h);
            if (d < 0) { h.Dispose(); throw Interop.Fail(Interop.LastError()); }
            _handle = h;
            Dimension = checked((int)d);
        }

        /// <summary>Loads ONNX Runtime from the host's library file, once per process (later calls keep the first).</summary>
        public static void InitRuntime(string onnxRuntimePath)
        {
            if (onnxRuntimePath == null) throw new ArgumentNullException(nameof(onnxRuntimePath));
            NativeAbi.EnsureLoaded();
            byte[] p = Interop.ToUtf8(onnxRuntimePath);
            fixed (byte* b = p)
                Interop.Check(NativeMethods.se_query_runtime_init(b, (UIntPtr)p.Length));
        }

        /// <summary>Opens the model in <paramref name="directory"/>; <paramref name="graph"/> names the ONNX
        /// file for Otzaria's model.json (null for Pardes, whose manifest names its own).</summary>
        public static QueryModel Open(string directory, string? graph = null)
        {
            if (directory == null) throw new ArgumentNullException(nameof(directory));
            NativeAbi.EnsureLoaded();
            byte[] d = Interop.ToUtf8(directory);
            byte[] g = Interop.ToUtf8(graph);
            fixed (byte* dp = d)
            fixed (byte* gp = g)
                return new QueryModel(Interop.Check(NativeMethods.se_query_model_open(dp, (UIntPtr)d.Length, gp, (UIntPtr)g.Length)));
        }

        /// <summary>The vector length.</summary>
        public int Dimension { get; }

        /// <summary>The query's vector (L2-normalized as the source's model requires).</summary>
        public float[] Embed(string query)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            byte[] q = Interop.ToUtf8(query);
            var v = new float[Dimension];
            long n;
            fixed (byte* qp = q)
            fixed (float* vp = v)
                n = NativeMethods.se_query_embed(_handle, qp, (UIntPtr)q.Length, vp, (UIntPtr)v.Length);
            if (n < 0) throw Interop.Fail(Interop.LastError());
            if (n != v.Length) Array.Resize(ref v, (int)n);
            return v;
        }

        /// <summary>The token ids the model runs for the query.</summary>
        public long[] QueryTokens(string query)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            byte[] q = Interop.ToUtf8(query);
            object? value;
            fixed (byte* qp = q)
                value = Wire.Take(NativeMethods.se_query_tokens(_handle, qp, (UIntPtr)q.Length), true);
            var list = new List<long>();
            if (value is IEnumerable items)
                foreach (object? x in items) list.Add(Convert.ToInt64(x, System.Globalization.CultureInfo.InvariantCulture));
            return list.ToArray();
        }

        public void Dispose() => _handle.Dispose();
    }
}
