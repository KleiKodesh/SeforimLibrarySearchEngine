// SeforimSearch.Engine: the .NET API of the native search engine (seforim_search_native), over
// its simple C ABI (engine-ffi/src/api.rs, semantic/ffi/simple.rs; USAGE-CAPABILITIES-API.md
// "Simple C ABI"). One file, netstandard2.0 (.NET 10 and .NET Framework 4.8).
//
// Scope: ONLY what KitveiHakodesh uses (library search streamed, group terms, hit positions,
// locate lines, index build / writer / merge / FM sidecar / refresh / new terms, completion, user
// index set and its documents, the documents index (catalog) with binary batches and match
// columns, Otzaria's vector set, Lucene KNN, the query model, paired readings, cancellation).
//
// Wire format: MessagePack only (KitveiHakodesh's). Each request is written once straight into
// MessagePack and each reply decoded once straight into its typed class; hit batches, locate
// output, positions and match columns are binary and read through spans. No syntax is read
// here: the app passes words + per-word flags.
//
// Every search is cancellable: a CancellationToken cancels its native token, and a new search
// on an index cancels the previous one (CancelCurrentSearch cancels on demand).
using System;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace SeforimSearch.Engine
{
    // ══ errors ══════════════════════════════════════════════════════════════

    /// <summary>The kind of an engine error (the C ABI's error codes).</summary>
    public enum SeforimErrorCode { None = 0, Other = 1, Cancelled = 2, StaleResume = 3, NeedsRebuild = 4, NewerEngine = 5 }

    /// <summary>An error the native engine reported. A cancelled call throws
    /// <see cref="OperationCanceledException"/> instead.</summary>
    public sealed class SeforimEngineException : Exception
    {
        public SeforimEngineException(string message) : this(message, SeforimErrorCode.Other) { }
        public SeforimEngineException(string message, SeforimErrorCode code) : base(message) { Code = code; }
        public SeforimErrorCode Code { get; }
        public bool IsStaleResume => Code == SeforimErrorCode.StaleResume;
        /// <summary>The index format or schema is not read by this engine: rebuild it.</summary>
        public bool NeedsRebuild => Code == SeforimErrorCode.NeedsRebuild;
        public bool IsFromNewerEngine => Code == SeforimErrorCode.NewerEngine;
    }

    // ══ native library ══════════════════════════════════════════════════════

    /// <summary>The native library's ABI check. Every entry point calls <see cref="EnsureLoaded"/>,
    /// which also switches the process to MessagePack.</summary>
    public static class NativeAbi
    {
        /// <summary>The C ABI this package is built for (= engine-ffi SE_ABI_VERSION).</summary>
        public const int Expected = 75;

        private static readonly object Gate = new object();
        private static volatile bool _checked;
        private static string _engine = "";

        /// <summary>The loaded library's ABI (0 when it predates <c>se_about</c>).</summary>
        public static int Loaded
        {
            get
            {
                try { return About().Abi; }
                catch (EntryPointNotFoundException) { return 0; }
            }
        }

        /// <summary>The engine crate's version.</summary>
        public static string EngineVersion { get { EnsureLoaded(); return _engine; } }

        public static void EnsureLoaded()
        {
            if (_checked) return;
            lock (Gate)
            {
                if (_checked) return;
                // MessagePack first: se_about replies in the wire format
                if (Native.se_set_wire_format(1) != 0) throw new SeforimEngineException("se_set_wire_format failed");
                var about = About();
                Verify(about.Abi, Expected);
                _engine = about.Engine;
                _checked = true;
            }
        }

        /// <summary>Kept for hosts that call it: MessagePack is always on.</summary>
        public static void UseMessagePack() => EnsureLoaded();

        public static void Verify(int loaded, int expected = Expected)
        {
            if (loaded == expected) return;
            throw new SeforimEngineException("seforim_search_native ABI mismatch: the .NET package needs ABI " + expected +
                ", the loaded library has ABI " + loaded + ". Use the native library built for this package version.");
        }

        private static unsafe (int Abi, string Engine) About()
        {
            Native.se_set_wire_format(1);
            Native.Bytes b;
            Native.Check(Native.se_about(&b));
            return Native.Take(b, s =>
            {
                var r = new MpReader(s);
                int abi = 0; string engine = "";
                for (int n = r.Map(); n > 0; n--)
                    switch (r.Str())
                    {
                        case "abi": abi = (int)r.Long(); break;
                        case "engine": engine = r.Str(); break;
                        default: r.Skip(); break;
                    }
                return (abi, engine);
            });
        }
    }

    /// <summary>Lowers the calling thread's priority while held (background index work).</summary>
    public sealed class BackgroundPriority : IDisposable
    {
        private bool _disposed;
        private BackgroundPriority() { NativeAbi.EnsureLoaded(); Native.se_thread_background_begin(); }
        public static BackgroundPriority Enter() => new BackgroundPriority();
        public void Dispose()
        {
            if (_disposed) return;
            _disposed = true;
            Native.se_thread_background_end();
        }
    }

    internal static unsafe class Native
    {
        private const string Lib = "seforim_search_native";

        [StructLayout(LayoutKind.Sequential)]
        internal struct Bytes { public byte* Ptr; public UIntPtr Len; }

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern void se_free(Bytes b);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_error(Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_about(Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_set_wire_format(uint format);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_open(byte* path, UIntPtr pathLen, byte* opts, UIntPtr optsLen, ulong* h);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_close(ulong h);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_call(ulong h, byte* req, UIntPtr len, Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_search_open(ulong h, byte* req, UIntPtr len, ulong cancel, ulong* s);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_next(ulong s, ulong maxHits, Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_session_call(ulong s, byte* req, UIntPtr len, Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_cancel_new(ulong* c);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_cancel(ulong c);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_cancel_free(ulong c);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_writer_new(ulong h, byte* opts, UIntPtr len, ulong* w);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_writer_feed(ulong w, uint kind, byte* bytes, UIntPtr len);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_writer_op(ulong w, byte* req, UIntPtr len, Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_writer_save(ulong w, uint mode, byte* opts, UIntPtr len, ulong cancel, Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern void se_thread_background_begin();
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern void se_thread_background_end();
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_sem_open(byte* kind, UIntPtr kindLen, byte* path, UIntPtr pathLen, byte* opts, UIntPtr optsLen, ulong* h);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_sem_call(ulong h, byte* req, UIntPtr len, ulong cancel, Bytes* o);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)] internal static extern int se_sem_embed(ulong h, byte* texts, UIntPtr len, int asPassage, Bytes* o);

        internal delegate T Reader<T>(ReadOnlySpan<byte> bytes);
        internal delegate T ReaderFn<T>(ref MpReader r);

        /// <summary>Throws the thread's last engine error when a call failed.</summary>
        internal static void Check(int status)
        {
            if (status == 0) return;
            Bytes b;
            if (se_error(&b) != 0) throw new SeforimEngineException("unknown engine error");
            var (code, cancelled, message) = Take(b, s =>
            {
                var r = new MpReader(s);
                int c = 1; bool x = false; string m = "";
                for (int n = r.Map(); n > 0; n--)
                    switch (r.Str())
                    {
                        case "code": c = (int)r.Long(); break;
                        case "cancelled": x = r.Bool(); break;
                        case "message": m = r.Str(); break;
                        default: r.Skip(); break;
                    }
                return (c, x, m);
            });
            if (cancelled || code == (int)SeforimErrorCode.Cancelled) throw new OperationCanceledException(message);
            throw new SeforimEngineException(message, code >= 0 && code <= 5 ? (SeforimErrorCode)code : SeforimErrorCode.Other);
        }

        /// <summary>Reads an engine buffer once, then frees it.</summary>
        internal static T Take<T>(Bytes b, Reader<T> read)
        {
            try { return read(new ReadOnlySpan<byte>(b.Ptr, checked((int)(ulong)b.Len))); }
            finally { se_free(b); }
        }

        internal static void Free(Bytes b) => se_free(b);

        internal static T Call<T>(ulong h, Mp req, Reader<T> read)
        {
            Bytes o;
            byte[] q = req.ToArray();
            fixed (byte* p = q) Check(se_call(h, p, (UIntPtr)q.Length, &o));
            return Take(o, read);
        }

        internal static void Call(ulong h, Mp req) => Call(h, req, _ => 0);

        internal static T SessionCall<T>(ulong s, Mp req, Reader<T> read)
        {
            Bytes o;
            byte[] q = req.ToArray();
            fixed (byte* p = q) Check(se_session_call(s, p, (UIntPtr)q.Length, &o));
            return Take(o, read);
        }

        internal static T WriterOp<T>(ulong w, Mp req, Reader<T> read)
        {
            Bytes o;
            byte[] q = req.ToArray();
            fixed (byte* p = q) Check(se_writer_op(w, p, (UIntPtr)q.Length, &o));
            return Take(o, read);
        }

        internal static T SemCall<T>(ulong h, Mp req, ulong cancel, Reader<T> read)
        {
            Bytes o;
            byte[] q = req.ToArray();
            fixed (byte* p = q) Check(se_sem_call(h, p, (UIntPtr)q.Length, cancel, &o));
            return Take(o, read);
        }

        internal static ulong Open(string path, Mp opts)
        {
            NativeAbi.EnsureLoaded();
            byte[] d = Utf8(path), o = opts.ToArray();
            ulong h;
            fixed (byte* dp = d) fixed (byte* op = o) Check(se_open(dp, (UIntPtr)d.Length, op, (UIntPtr)o.Length, &h));
            return h;
        }

        internal static ulong SemOpen(string kind, string path, Mp opts)
        {
            NativeAbi.EnsureLoaded();
            byte[] k = Utf8(kind), d = Utf8(path), o = opts.ToArray();
            ulong h;
            fixed (byte* kp = k) fixed (byte* dp = d) fixed (byte* op = o)
                Check(se_sem_open(kp, (UIntPtr)k.Length, dp, (UIntPtr)d.Length, op, (UIntPtr)o.Length, &h));
            return h;
        }

        internal static byte[] Utf8(string? s) => Encoding.UTF8.GetBytes(s ?? "");

        /// <summary>A map reply's value at <paramref name="key"/>, read with <paramref name="read"/>.</summary>
        internal static T One<T>(ReadOnlySpan<byte> s, string key, ReaderFn<T> read)
        {
            var r = new MpReader(s);
            T v = default!;
            for (int n = r.Map(); n > 0; n--)
                if (r.Str() == key) v = read(ref r);
                else r.Skip();
            return v;
        }

        internal static List<ulong> U64s(ReadOnlySpan<byte> s)
        {
            var list = new List<ulong>(s.Length / 8);
            for (int i = 0; i + 8 <= s.Length; i += 8) list.Add(BinaryPrimitives.ReadUInt64LittleEndian(s.Slice(i)));
            return list;
        }

        internal static uint[] U32s(ReadOnlySpan<byte> s)
        {
            var a = new uint[s.Length / 4];
            for (int i = 0; i < a.Length; i++) a[i] = BinaryPrimitives.ReadUInt32LittleEndian(s.Slice(4 * i));
            return a;
        }
    }

    /// <summary>A native handle (any kind), closed once.</summary>
    internal sealed class Handle : IDisposable
    {
        private long _h;
        internal Handle(ulong h) { _h = (long)h; }
        internal ulong Value
        {
            get
            {
                long h = Interlocked.Read(ref _h);
                if (h == 0) throw new ObjectDisposedException("engine handle");
                return (ulong)h;
            }
        }
        internal bool IsOpen => Interlocked.Read(ref _h) != 0;
        /// <summary>The engine consumed the handle (a closing save): forget it.</summary>
        internal ulong Detach() => (ulong)Interlocked.Exchange(ref _h, 0);
        public void Dispose()
        {
            long h = Interlocked.Exchange(ref _h, 0);
            if (h != 0) Native.se_close((ulong)h);
            GC.SuppressFinalize(this);
        }
        ~Handle()
        {
            long h = Interlocked.Exchange(ref _h, 0);
            if (h != 0) Native.se_close((ulong)h);
        }
    }

    /// <summary>A native cancel token tied to a CancellationToken (freed with the operation).</summary>
    internal sealed unsafe class NativeCancel : IDisposable
    {
        private long _c;
        private CancellationTokenRegistration _registration;

        internal NativeCancel(CancellationToken ct)
        {
            ulong c;
            Native.Check(Native.se_cancel_new(&c));
            _c = (long)c;
            if (ct.CanBeCanceled) _registration = ct.Register(s => ((NativeCancel)s!).Cancel(), this);
        }

        internal ulong Value => (ulong)Interlocked.Read(ref _c);

        /// <summary>Any thread; a freed token is an unknown handle to the engine, never a dangling pointer.</summary>
        internal void Cancel()
        {
            long c = Interlocked.Read(ref _c);
            if (c != 0) Native.se_cancel((ulong)c);
        }

        public void Dispose()
        {
            _registration.Dispose();
            long c = Interlocked.Exchange(ref _c, 0);
            if (c != 0) Native.se_cancel_free((ulong)c);
        }
    }

    // ══ MessagePack (written once, read once) ═══════════════════════════════

    /// <summary>Writes one MessagePack request; maps and arrays get a 32-bit header patched with
    /// their count on <see cref="End"/>.</summary>
    internal sealed class Mp
    {
        private byte[] _b = new byte[256];
        private int _n;
        private readonly int[] _at = new int[64];
        private readonly int[] _count = new int[64];
        private readonly bool[] _map = new bool[64];
        private int _depth;

        internal static Mp Op(string op) => new Mp().Map().Key("op").Str(op);

        internal byte[] ToArray()
        {
            if (_depth != 0) throw new InvalidOperationException("unclosed request");
            var r = new byte[_n];
            Buffer.BlockCopy(_b, 0, r, 0, _n);
            return r;
        }

        private void Ensure(int more)
        {
            if (_n + more > _b.Length) System.Array.Resize(ref _b, Math.Max(_b.Length * 2, _n + more));
        }

        private void Value()
        {
            if (_depth > 0 && !_map[_depth - 1]) _count[_depth - 1]++;
        }

        private void Byte(byte v) { Ensure(1); _b[_n++] = v; }

        private void Big(ulong v, int bytes)
        {
            Ensure(bytes);
            for (int k = bytes - 1; k >= 0; k--) _b[_n++] = (byte)(v >> (8 * k));
        }

        internal Mp Map() => Begin(true);
        internal Mp Array() => Begin(false);

        private Mp Begin(bool map)
        {
            Value();
            _at[_depth] = _n;
            _count[_depth] = 0;
            _map[_depth] = map;
            _depth++;
            Byte(map ? (byte)0xdf : (byte)0xdd);
            Big(0, 4);
            return this;
        }

        internal Mp End()
        {
            _depth--;
            int at = _at[_depth] + 1, c = _count[_depth];
            _b[at] = (byte)(c >> 24); _b[at + 1] = (byte)(c >> 16); _b[at + 2] = (byte)(c >> 8); _b[at + 3] = (byte)c;
            return this;
        }

        internal Mp Key(string k)
        {
            _count[_depth - 1]++;
            RawStr(k);
            return this;
        }

        private void StrHeader(int n)
        {
            if (n <= 31) Byte((byte)(0xa0 | n));
            else if (n <= 0xff) { Byte(0xd9); Big((ulong)n, 1); }
            else if (n <= 0xffff) { Byte(0xda); Big((ulong)n, 2); }
            else { Byte(0xdb); Big((ulong)n, 4); }
        }

        private void RawStr(string s)
        {
            int n = Encoding.UTF8.GetByteCount(s);
            StrHeader(n);
            Ensure(n);
            _n += Encoding.UTF8.GetBytes(s, 0, s.Length, _b, _n);
        }

        internal Mp Str(string? s) { Value(); RawStr(s ?? ""); return this; }

        internal Mp Bin(byte[] data)
        {
            Value();
            int n = data.Length;
            if (n <= 0xff) { Byte(0xc4); Big((ulong)n, 1); }
            else if (n <= 0xffff) { Byte(0xc5); Big((ulong)n, 2); }
            else { Byte(0xc6); Big((ulong)n, 4); }
            Ensure(n);
            Buffer.BlockCopy(data, 0, _b, _n, n);
            _n += n;
            return this;
        }

        internal Mp Long(long v)
        {
            if (v >= 0) return ULong((ulong)v);
            Value();
            if (v >= -32) Byte((byte)(sbyte)v);
            else if (v >= sbyte.MinValue) { Byte(0xd0); Big((ulong)v, 1); }
            else if (v >= short.MinValue) { Byte(0xd1); Big((ulong)v, 2); }
            else if (v >= int.MinValue) { Byte(0xd2); Big((ulong)v, 4); }
            else { Byte(0xd3); Big((ulong)v, 8); }
            return this;
        }

        internal Mp ULong(ulong v)
        {
            Value();
            if (v <= 0x7f) Byte((byte)v);
            else if (v <= 0xff) { Byte(0xcc); Big(v, 1); }
            else if (v <= 0xffff) { Byte(0xcd); Big(v, 2); }
            else if (v <= 0xffffffffUL) { Byte(0xce); Big(v, 4); }
            else { Byte(0xcf); Big(v, 8); }
            return this;
        }

        internal Mp Double(double v)
        {
            if (double.IsNaN(v) || double.IsInfinity(v)) throw new ArgumentException("not a finite number");
            Value();
            Byte(0xcb);
            Big((ulong)BitConverter.DoubleToInt64Bits(v), 8);
            return this;
        }

        internal Mp Float(float v)
        {
            Value();
            Byte(0xca);
            Big(BitConverter.ToUInt32(BitConverter.GetBytes(v), 0), 4);
            return this;
        }

        internal Mp Bool(bool v) { Value(); Byte(v ? (byte)0xc3 : (byte)0xc2); return this; }
        internal Mp Nil() { Value(); Byte(0xc0); return this; }

        internal Mp Field(string k, string v) => Key(k).Str(v);
        internal Mp Field(string k, long v) => Key(k).Long(v);
        internal Mp Field(string k, bool v) => Key(k).Bool(v);

        internal Mp Longs(IEnumerable<long> vs) { Array(); foreach (long v in vs) Long(v); return End(); }
        internal Mp Strs(IEnumerable<string> vs) { Array(); foreach (string v in vs) Str(v); return End(); }
        internal Mp Floats(float[] vs) { Array(); foreach (float v in vs) Float(v); return End(); }

        /// <summary>A plain value: string, bool, integer, floating point, null or bytes (bin).</summary>
        internal Mp Any(object? v)
        {
            switch (v)
            {
                case null: return Nil();
                case string s: return Str(s);
                case bool b: return Bool(b);
                case ulong u: return ULong(u);
                case long l: return Long(l);
                case int i: return Long(i);
                case uint i: return ULong(i);
                case double d: return Double(d);
                case float f: return Double(f);
                case byte[] bytes: return Bin(bytes);
                default: throw new ArgumentException("unsupported value type " + v.GetType().FullName);
            }
        }
    }

    /// <summary>Reads MessagePack once, straight into the caller's types.</summary>
    internal unsafe ref struct MpReader
    {
        private readonly ReadOnlySpan<byte> _s;
        private int _i;

        internal MpReader(ReadOnlySpan<byte> s) { _s = s; _i = 0; }

        private byte Next()
        {
            if (_i >= _s.Length) throw new FormatException("unexpected end of MessagePack");
            return _s[_i++];
        }

        private ulong Big(int n)
        {
            ulong v = 0;
            for (int k = 0; k < n; k++) v = (v << 8) | Next();
            return v;
        }

        /// <summary>Consumes a nil; false (nothing consumed) for another value.</summary>
        internal bool Nil()
        {
            if (_i < _s.Length && _s[_i] == 0xc0) { _i++; return true; }
            return false;
        }

        internal int Map()
        {
            byte t = Next();
            if ((t & 0xf0) == 0x80) return t & 0x0f;
            if (t == 0xde) return (int)Big(2);
            if (t == 0xdf) return checked((int)Big(4));
            throw new FormatException("expected a MessagePack map");
        }

        internal int Array()
        {
            byte t = Next();
            if ((t & 0xf0) == 0x90) return t & 0x0f;
            if (t == 0xdc) return (int)Big(2);
            if (t == 0xdd) return checked((int)Big(4));
            throw new FormatException("expected a MessagePack array");
        }

        private int StrLen(byte t)
        {
            if ((t & 0xe0) == 0xa0) return t & 0x1f;
            if (t == 0xd9) return (int)Big(1);
            if (t == 0xda) return (int)Big(2);
            if (t == 0xdb) return checked((int)Big(4));
            return -1;
        }

        internal string Str()
        {
            int n = StrLen(Next());
            if (n < 0) throw new FormatException("expected a MessagePack string");
            if (n == 0) return "";
            if (_i + n > _s.Length) throw new FormatException("MessagePack string past the end");
            string s;
            fixed (byte* p = &_s[_i]) s = Encoding.UTF8.GetString(p, n);
            _i += n;
            return s;
        }

        internal string? StrOrNil() => Nil() ? null : Str();

        internal long Long()
        {
            byte t = Next();
            if (t <= 0x7f) return t;
            if (t >= 0xe0) return (sbyte)t;
            switch (t)
            {
                case 0xcc: return (long)Big(1);
                case 0xcd: return (long)Big(2);
                case 0xce: return (long)Big(4);
                case 0xcf: return checked((long)Big(8));
                case 0xd0: return (sbyte)Big(1);
                case 0xd1: return (short)Big(2);
                case 0xd2: return (int)Big(4);
                case 0xd3: return (long)Big(8);
                case 0xca: { uint u = (uint)Big(4); return (long)*(float*)&u; }
                case 0xcb: return (long)BitConverter.Int64BitsToDouble((long)Big(8));
                default: throw new FormatException("expected a MessagePack integer");
            }
        }

        internal ulong ULong()
        {
            if (_i < _s.Length && _s[_i] == 0xcf) { _i++; return Big(8); }
            return checked((ulong)Long());
        }

        internal long? LongOrNil() => Nil() ? (long?)null : Long();

        internal double Double()
        {
            byte t = _i < _s.Length ? _s[_i] : (byte)0;
            if (t == 0xca) { _i++; uint u = (uint)Big(4); return *(float*)&u; }
            if (t == 0xcb) { _i++; return BitConverter.Int64BitsToDouble((long)Big(8)); }
            return Long();
        }

        internal bool Bool()
        {
            byte t = Next();
            if (t == 0xc3) return true;
            if (t == 0xc2) return false;
            throw new FormatException("expected a MessagePack bool");
        }

        internal byte[] Bin()
        {
            byte t = Next();
            int n = t == 0xc4 ? (int)Big(1) : t == 0xc5 ? (int)Big(2) : t == 0xc6 ? checked((int)Big(4)) : StrLen(t);
            if (n < 0) throw new FormatException("expected MessagePack bytes");
            var b = _s.Slice(_i, n).ToArray();
            _i += n;
            return b;
        }

        internal List<string> Strs()
        {
            int n = Array();
            var l = new List<string>(n);
            for (int k = 0; k < n; k++) l.Add(Str());
            return l;
        }

        internal List<long> Longs()
        {
            int n = Array();
            var l = new List<long>(n);
            for (int k = 0; k < n; k++) l.Add(Long());
            return l;
        }

        internal void Skip() => Value();

        /// <summary>Any value as string / long / ulong / double / bool / null / byte[] /
        /// List&lt;object?&gt; / Dictionary&lt;string, object?&gt; (for open-shaped replies).</summary>
        internal object? Value()
        {
            if (_i >= _s.Length) throw new FormatException("unexpected end of MessagePack");
            byte t = _s[_i];
            if (t <= 0x7f || t >= 0xe0 || (t >= 0xcc && t <= 0xce) || (t >= 0xd0 && t <= 0xd3)) return Long();
            if (t == 0xcf) { _i++; ulong u = Big(8); return u > long.MaxValue ? (object)u : (long)u; }
            if (t == 0xca || t == 0xcb) return Double();
            if (t == 0xc0) { _i++; return null; }
            if (t == 0xc2 || t == 0xc3) return Bool();
            if ((t & 0xe0) == 0xa0 || t == 0xd9 || t == 0xda || t == 0xdb) return Str();
            if (t == 0xc4 || t == 0xc5 || t == 0xc6) return Bin();
            if ((t & 0xf0) == 0x90 || t == 0xdc || t == 0xdd)
            {
                int n = Array();
                var l = new List<object?>(Math.Min(n, 1 << 16));
                for (int k = 0; k < n; k++) l.Add(Value());
                return l;
            }
            if ((t & 0xf0) == 0x80 || t == 0xde || t == 0xdf)
            {
                int n = Map();
                var d = new Dictionary<string, object?>(StringComparer.Ordinal);
                for (int k = 0; k < n; k++)
                {
                    object? key = Value();
                    d[key as string ?? Convert.ToString(key, System.Globalization.CultureInfo.InvariantCulture) ?? ""] = Value();
                }
                return d;
            }
            throw new FormatException("unsupported MessagePack type 0x" + t.ToString("x2"));
        }
    }

    // ══ schema ══════════════════════════════════════════════════════════════

    /// <summary>One field of a host-declared schema (type: u64, i64, f64, text, facet, bytes).</summary>
    public sealed class FieldSpec
    {
        public FieldSpec(string name, string type) { Name = name; Type = type; }
        public string Name { get; }
        public string Type { get; }
        public bool Indexed { get; set; }
        public bool Fast { get; set; }
        public bool Stored { get; set; }
        public bool Positions { get; set; }
        public string? Tokenizer { get; set; }

        internal void Write(Mp w)
        {
            w.Map().Field("name", Name).Field("type", Type).Field("indexed", Indexed).Field("fast", Fast)
                .Field("stored", Stored).Field("positions", Positions);
            if (Tokenizer != null) w.Field("tokenizer", Tokenizer);
            w.End();
        }

        internal static FieldSpec Read(ref MpReader r)
        {
            string name = "", type = "";
            bool indexed = false, fast = false, stored = false, positions = false;
            string? tokenizer = null;
            for (int n = r.Map(); n > 0; n--)
                switch (r.Str())
                {
                    case "name": name = r.Str(); break;
                    case "type": type = r.Str(); break;
                    case "indexed": indexed = r.Bool(); break;
                    case "fast": fast = r.Bool(); break;
                    case "stored": stored = r.Bool(); break;
                    case "positions": positions = r.Bool(); break;
                    case "tokenizer": tokenizer = r.StrOrNil(); break;
                    default: r.Skip(); break;
                }
            return new FieldSpec(name, type) { Indexed = indexed, Fast = fast, Stored = stored, Positions = positions, Tokenizer = tokenizer };
        }
    }

    /// <summary>A host-declared schema: fields and their roles (key, sort, group, scope, flags,
    /// text, marked, first_word, last_word for a line index).</summary>
    public sealed class SchemaSpec
    {
        public List<FieldSpec> Fields { get; } = new List<FieldSpec>();
        public Dictionary<string, string> Roles { get; } = new Dictionary<string, string>(StringComparer.Ordinal);

        internal void Write(Mp w)
        {
            w.Map().Key("fields").Array();
            foreach (var f in Fields) f.Write(w);
            w.End().Key("roles").Map();
            foreach (var kv in Roles) w.Field(kv.Key, kv.Value);
            w.End().End();
        }

        internal static SchemaSpec Read(ref MpReader r)
        {
            var spec = new SchemaSpec();
            for (int n = r.Map(); n > 0; n--)
                switch (r.Str())
                {
                    case "fields":
                        for (int k = r.Array(); k > 0; k--) spec.Fields.Add(FieldSpec.Read(ref r));
                        break;
                    case "roles":
                        for (int k = r.Map(); k > 0; k--) { string role = r.Str(); spec.Roles[role] = r.Str(); }
                        break;
                    default: r.Skip(); break;
                }
            return spec;
        }
    }

    /// <summary>The line index's profile: with positions (word distance, exact windows) or
    /// without (FtsLib's), keep marks (vocalized search) or not.</summary>
    public sealed class IndexOptions
    {
        public bool Positions { get; set; } = true;
        public bool KeepMarks { get; set; }

        private static readonly string[] LineColumns = { "line_first", "line_last", "line_flags", "section_id",
            "chunk_key", "line_hash", "text_hash", "line_check", "window_keys" };

        /// <summary>The schema of a line index with this profile.</summary>
        public SchemaSpec Schema()
        {
            var s = new SchemaSpec();
            s.Fields.Add(new FieldSpec("line_id", "u64") { Indexed = true, Fast = true });
            s.Fields.Add(new FieldSpec("position", "u64") { Fast = true });
            s.Fields.Add(new FieldSpec("book_id", "u64") { Fast = true });
            s.Fields.Add(new FieldSpec("text", "text") { Indexed = true, Positions = Positions, Tokenizer = KeepMarks ? "hebrew_marked" : "hebrew" });
            if (KeepMarks) s.Fields.Add(new FieldSpec("marked", "u64") { Indexed = true });
            foreach (string name in LineColumns) s.Fields.Add(new FieldSpec(name, "u64") { Fast = true });
            s.Roles["key"] = "line_id"; s.Roles["sort"] = "position"; s.Roles["group"] = "book_id"; s.Roles["text"] = "text";
            s.Roles["first_word"] = "line_first"; s.Roles["last_word"] = "line_last"; s.Roles["flags"] = "line_flags"; s.Roles["scope"] = "section_id";
            if (KeepMarks) s.Roles["marked"] = "marked";
            return s;
        }

        internal List<string> FieldNames()
        {
            var names = new List<string>();
            foreach (var f in Schema().Fields) names.Add(f.Name);
            return names;
        }

        internal Mp CreateOptions(string kind)
        {
            var w = new Mp().Map().Field("kind", kind).Field("create", true).Key("schema");
            Schema().Write(w);
            return w.End();
        }
    }

    // ══ search options (words + flags; the app parses its own syntax) ═══════

    public enum TypoMode { Otzaria = 0, FullEdit1 = 1 }
    public enum KtivRules { Otzaria = 0, FtsLib = 1 }
    public enum UserSources { All = 0, Library = 1, User = 2 }

    /// <summary>One word's flags and alternatives; unset = the search's default.</summary>
    public sealed class WordOptions
    {
        public bool? GrammarPrefixes { get; set; }
        public bool? GrammarSuffixes { get; set; }
        public bool? AramaicPrefixes { get; set; }
        public bool? AramaicSuffixes { get; set; }
        public bool? KtivMaleHaser { get; set; }
        public KtivRules? KtivRules { get; set; }
        public bool? PartOfWord { get; set; }
        public bool? AdvancedPrefixes { get; set; }
        public bool? AdvancedSuffixes { get; set; }
        public bool? IgnoreQuotes { get; set; }
        public bool? ExactQuotes { get; set; }
        public bool? SpellingErrors { get; set; }
        public bool? MatchNikud { get; set; }
        public bool? MatchTeamim { get; set; }
        public TypoMode? TypoMode { get; set; }
        public int? PrefixMaxLetters { get; set; }
        public int? SuffixMaxLetters { get; set; }
        public int? PartOfWordMaxLetters { get; set; }
        public int? GrammarPrefixMaxLetters { get; set; }
        /// <summary>Plain-word alternatives (OR inside the word's slot).</summary>
        public List<string> Alternatives { get; } = new List<string>();
        /// <summary>Alternatives with their own flags.</summary>
        public List<WordSpec> AlternativeWords { get; } = new List<WordSpec>();
        public List<string> LexicalForms { get; } = new List<string>();
        public int? MaxExpandedTerms { get; set; }
        /// <summary>Fuzzy word (0..2 edits).</summary>
        public int? FuzzyDistance { get; set; }
        /// <summary>The word is a wildcard pattern (<c>*</c> any run, <c>?</c> one letter).</summary>
        public string? Wildcard { get; set; }
        /// <summary>The word is a regex over a whole term.</summary>
        public string? Regex { get; set; }
        public bool FtsLibGrammarPrefixes { get; set; }
        public bool FtsLibGrammarSuffixes { get; set; }
        /// <summary>A negative word (lines holding it are excluded).</summary>
        public bool? Exclude { get; set; }
        /// <summary>Words with the same phrase id form one quoted phrase.</summary>
        public int? Phrase { get; set; }
        /// <summary>At most this many words between this word and the next (ordered).</summary>
        public int? GapToNext { get; set; }

        internal void WriteFields(Mp w)
        {
            w.Key("alternatives").Array();
            foreach (var a in Alternatives) w.Str(a);
            foreach (var a in AlternativeWords) a.Write(w);
            w.End();
            if (Wildcard != null) w.Field("wildcard", Wildcard);
            if (Regex != null) w.Field("regex", Regex);
            if (FtsLibGrammarPrefixes || FtsLibGrammarSuffixes)
                w.Key("ftslib_grammar").Map().Field("prefixes", FtsLibGrammarPrefixes).Field("suffixes", FtsLibGrammarSuffixes).End();
            if (Exclude.HasValue) w.Field("exclude", Exclude.Value);
            if (Phrase.HasValue) w.Field("phrase", Math.Max(0, Phrase.Value));
            if (GapToNext.HasValue) w.Field("gap_to_next", Math.Max(0, GapToNext.Value));
            if (LexicalForms.Count > 0) w.Key("lexical_forms").Strs(LexicalForms);
            if (MaxExpandedTerms.HasValue)
            {
                if (MaxExpandedTerms.Value < 0) throw new ArgumentOutOfRangeException(nameof(MaxExpandedTerms));
                w.Field("max_expanded_terms", MaxExpandedTerms.Value);
            }
            if (FuzzyDistance.HasValue)
            {
                if (FuzzyDistance.Value < 0 || FuzzyDistance.Value > 2) throw new ArgumentOutOfRangeException(nameof(FuzzyDistance));
                w.Field("fuzzy_distance", FuzzyDistance.Value);
            }
            SearchOptions.WordFields(w, GrammarPrefixes, GrammarSuffixes, AramaicPrefixes, AramaicSuffixes, KtivMaleHaser,
                PartOfWord, AdvancedPrefixes, AdvancedSuffixes, IgnoreQuotes, ExactQuotes, SpellingErrors, MatchNikud,
                MatchTeamim, TypoMode, PrefixMaxLetters, SuffixMaxLetters, PartOfWordMaxLetters, GrammarPrefixMaxLetters, KtivRules);
        }
    }

    /// <summary>A word of a search: its text and flags.</summary>
    public sealed class WordSpec
    {
        public WordSpec(string text) { Text = text ?? ""; }
        public WordSpec(string text, WordOptions options) : this(text) { Options = options ?? new WordOptions(); }
        public string Text { get; set; }
        public WordOptions Options { get; } = new WordOptions();

        internal void Write(Mp w)
        {
            w.Map().Field("text", Text ?? "");
            Options.WriteFields(w);
            w.End();
        }
    }

    /// <summary>A phrase alternative: these words as one more way to match.</summary>
    public sealed class PhraseOptions
    {
        public PhraseOptions() { }
        public PhraseOptions(IEnumerable<WordSpec> terms) { Terms.AddRange(terms); }
        public List<WordSpec> Terms { get; } = new List<WordSpec>();
        public bool IgnoreQuotes { get; set; }

        internal void Write(Mp w)
        {
            w.Map().Key("terms").Array();
            foreach (var t in Terms) t.Write(w);
            w.End().Field("ignore_quotes", IgnoreQuotes).End();
        }
    }

    /// <summary>A search: words + flags, the defaults for words that set nothing, and the
    /// query-level options.</summary>
    public sealed class SearchOptions
    {
        public SearchOptions() { }
        public SearchOptions(IEnumerable<WordSpec> terms) { Terms.AddRange(terms); }

        public List<WordSpec> Terms { get; } = new List<WordSpec>();
        public UserSources Sources { get; set; } = UserSources.All;
        public IReadOnlyList<string>? PathPrefixes { get; set; }
        /// <summary>Per-hit BM25 score.</summary>
        public bool WithScores { get; set; }

        public bool GrammarPrefixes { get; set; }
        public bool GrammarSuffixes { get; set; }
        public bool AramaicPrefixes { get; set; }
        public bool AramaicSuffixes { get; set; }
        public bool KtivMaleHaser { get; set; }
        public KtivRules KtivRules { get; set; }
        public bool PartOfWord { get; set; }
        public bool AdvancedPrefixes { get; set; }
        public bool AdvancedSuffixes { get; set; }
        public bool IgnoreQuotes { get; set; }
        public bool ExactQuotes { get; set; }
        public bool SpellingErrors { get; set; }
        public bool MatchNikud { get; set; }
        public bool MatchTeamim { get; set; }
        public TypoMode TypoMode { get; set; }
        public int? PrefixMaxLetters { get; set; }
        public int? SuffixMaxLetters { get; set; }
        public int? PartOfWordMaxLetters { get; set; }
        public int? GrammarPrefixMaxLetters { get; set; }

        /// <summary>Word distance: null = no limit.</summary>
        public int? MaxWordDistance { get; set; }
        public bool RequireOrdered { get; set; }
        public int ContextWords { get; set; } = 8;
        public List<long>? Books { get; set; }
        /// <summary>Inclusive catalog position ranges.</summary>
        public List<(long First, long Last)>? PositionRanges { get; set; }
        /// <summary>Over the expansion cap: decline (SearchInfo.Declined) instead of searching.</summary>
        public bool DeclineOverCap { get; set; }
        /// <summary>Substring find over position ranges.</summary>
        public bool Substring { get; set; }
        public List<PhraseOptions> PhraseAlternatives { get; } = new List<PhraseOptions>();
        public bool CrossLine { get; set; }
        /// <summary>Each hit keeps its decided word window (positions index).</summary>
        public bool WordWindows { get; set; }
        public bool SameSection { get; set; }
        /// <summary>Resume after this catalog position (with <see cref="ResumeStamp"/>).</summary>
        public long? AfterPosition { get; set; }
        public string? ResumeStamp { get; set; }
        /// <summary>The expansion cap (null: 2000; 0: uncapped).</summary>
        public int? MaxExpandedTerms { get; set; }

        internal void Write(Mp w)
        {
            w.Map().Key("terms").Array();
            foreach (var t in Terms) t.Write(w);
            w.End();
            if (AfterPosition.HasValue) w.Field("after_position", AfterPosition.Value);
            if (ResumeStamp != null) w.Field("resume_stamp", ResumeStamp);
            if (MaxExpandedTerms.HasValue)
            {
                if (MaxExpandedTerms.Value < 0) throw new ArgumentOutOfRangeException(nameof(MaxExpandedTerms));
                w.Field("max_expanded_terms", MaxExpandedTerms.Value);
            }
            if (Sources != UserSources.All) w.Field("sources", Sources == UserSources.Library ? "library" : "user");
            if (PathPrefixes != null) w.Key("path_prefixes").Strs(PathPrefixes);
            if (WithScores) w.Field("with_scores", true);
            if (CrossLine) w.Field("cross_line", true);
            if (WordWindows) w.Field("word_windows", true);
            if (SameSection) w.Field("same_section", true);
            WordFields(w, GrammarPrefixes, GrammarSuffixes, AramaicPrefixes, AramaicSuffixes, KtivMaleHaser,
                PartOfWord, AdvancedPrefixes, AdvancedSuffixes, IgnoreQuotes, ExactQuotes, SpellingErrors,
                MatchNikud, MatchTeamim, TypoMode, PrefixMaxLetters, SuffixMaxLetters, PartOfWordMaxLetters,
                GrammarPrefixMaxLetters, KtivRules);
            if (MaxWordDistance.HasValue) w.Field("max_word_distance", MaxWordDistance.Value);
            if (RequireOrdered) w.Field("require_ordered", true);
            w.Field("context_words", ContextWords);
            if (Books != null) w.Key("books").Longs(Books);
            if (PositionRanges != null)
            {
                w.Key("position_ranges").Array();
                foreach (var r in PositionRanges)
                {
                    if (r.First < 0 || r.Last < 0) throw new ArgumentOutOfRangeException(nameof(PositionRanges));
                    w.Array().Long(r.First).Long(r.Last).End();
                }
                w.End();
            }
            if (DeclineOverCap) w.Field("decline_over_cap", true);
            if (Substring) w.Field("substring", true);
            if (PhraseAlternatives.Count > 0)
            {
                w.Key("phrase_alternatives").Array();
                foreach (var p in PhraseAlternatives) p.Write(w);
                w.End();
            }
            w.End();
        }

        internal static void WordFields(Mp w, bool? grammarPrefixes, bool? grammarSuffixes, bool? aramaicPrefixes,
            bool? aramaicSuffixes, bool? ktivMaleHaser, bool? partOfWord, bool? advancedPrefixes, bool? advancedSuffixes,
            bool? ignoreQuotes, bool? exactQuotes, bool? spellingErrors, bool? matchNikud, bool? matchTeamim,
            TypoMode? typoMode, int? prefixMaxLetters, int? suffixMaxLetters, int? partOfWordMaxLetters,
            int? grammarPrefixMaxLetters, KtivRules? ktivRules)
        {
            void Flag(string name, bool? v) { if (v.HasValue) w.Field(name, v.Value); }
            void Limit(string name, int? v) { if (v.HasValue) w.Field(name, Math.Max(0, v.Value)); }
            Flag("grammar_prefixes", grammarPrefixes);
            Flag("grammar_suffixes", grammarSuffixes);
            Flag("aramaic_prefixes", aramaicPrefixes);
            Flag("aramaic_suffixes", aramaicSuffixes);
            Flag("ktiv_male_haser", ktivMaleHaser);
            Flag("part_of_word", partOfWord);
            Flag("advanced_prefixes", advancedPrefixes);
            Flag("advanced_suffixes", advancedSuffixes);
            Flag("ignore_quotes", ignoreQuotes);
            Flag("exact_quotes", exactQuotes);
            Flag("spelling_errors", spellingErrors);
            Flag("match_nikud", matchNikud);
            Flag("match_teamim", matchTeamim);
            if (typoMode.HasValue) w.Field("typo_mode", typoMode.Value == Engine.TypoMode.FullEdit1 ? "full_edit1" : "otzaria");
            Limit("prefix_max_letters", prefixMaxLetters);
            Limit("suffix_max_letters", suffixMaxLetters);
            Limit("part_of_word_max_letters", partOfWordMaxLetters);
            Limit("grammar_prefix_max_letters", grammarPrefixMaxLetters);
            if (ktivRules.HasValue) w.Field("ktiv_rules", ktivRules.Value == Engine.KtivRules.FtsLib ? "ftslib" : "otzaria");
        }
    }

    // ══ results ═════════════════════════════════════════════════════════════

    /// <summary>A hit: catalog position, line, book, the next line of a cross-line hit, the
    /// opt-in score.</summary>
    public readonly struct PlacedHit
    {
        public PlacedHit(long position, long lineId, long bookId, long? nextLineId = null, float? score = null)
        {
            Position = position; LineId = lineId; BookId = bookId; NextLineId = nextLineId; Score = score;
        }
        public long Position { get; }
        public long LineId { get; }
        public long BookId { get; }
        public long? NextLineId { get; }
        public float? Score { get; }
    }

    /// <summary>Exact totals: lines passing, per book, hits counted so far, final or not.</summary>
    public sealed class HitCounts
    {
        public HitCounts(long total, IReadOnlyDictionary<long, long> byBook, long validated, bool exact)
        {
            Total = total; ByBook = byBook; Validated = validated; Exact = exact;
        }
        public long Total { get; }
        public IReadOnlyDictionary<long, long> ByBook { get; }
        public long Validated { get; }
        public bool Exact { get; }

        internal static HitCounts Read(ref MpReader r)
        {
            long total = 0, validated = 0; bool exact = false;
            var books = new Dictionary<long, long>();
            for (int n = r.Map(); n > 0; n--)
                switch (r.Str())
                {
                    case "total": total = r.Long(); break;
                    case "validated": validated = r.Long(); break;
                    case "exact": exact = r.Bool(); break;
                    case "books":
                        for (int k = r.Array(); k > 0; k--) { r.Array(); long b = (long)r.ULong(); books[b] = r.Long(); }
                        break;
                    default: r.Skip(); break;
                }
            return new HitCounts(total, books, validated, exact);
        }
    }

    /// <summary>What a search reports beside its hits.</summary>
    public sealed class SearchInfo
    {
        public const string FmSidecarUnusable = "fm_sidecar_unusable";
        public SearchInfo(IReadOnlyList<string> notices, bool truncated, string orderStamp = "", bool declined = false)
        {
            Notices = notices; Truncated = truncated; OrderStamp = orderStamp; Declined = declined;
        }
        public IReadOnlyList<string> Notices { get; }
        /// <summary>A walk hit its expansion cap.</summary>
        public bool Truncated { get; }
        /// <summary>The catalog order the positions belong to (pass back with a resume).</summary>
        public string OrderStamp { get; }
        /// <summary>The search declined (over the cap with DeclineOverCap).</summary>
        public bool Declined { get; }

        internal static SearchInfo Read(ref MpReader r)
        {
            var notices = new List<string>(); bool truncated = false, declined = false; string stamp = "";
            for (int n = r.Map(); n > 0; n--)
                switch (r.Str())
                {
                    case "notices": notices = r.Strs(); break;
                    case "truncated": truncated = r.Bool(); break;
                    case "declined": declined = r.Bool(); break;
                    case "order_stamp": stamp = r.Str(); break;
                    default: r.Skip(); break;
                }
            return new SearchInfo(notices, truncated, stamp, declined);
        }
    }

    /// <summary>A hit given as its lines (the matched line, a short window's neighbours, a
    /// cross-line hit's next line), in document order.</summary>
    public readonly struct HitLines
    {
        public HitLines(long hitIndex, IReadOnlyList<(long LineId, string Text)> lines) { HitIndex = hitIndex; Lines = lines; }
        /// <summary>The hit's index in the search (-1: not a hit of this search).</summary>
        public long HitIndex { get; }
        public IReadOnlyList<(long LineId, string Text)> Lines { get; }
    }

    /// <summary>A located window: UTF-16 offsets into the (joined) text, marks as
    /// (start, length, term id) triples.</summary>
    public sealed class Snippet
    {
        public const int FlagLeadingEllipsis = 1;
        public const int FlagTrailingEllipsis = 2;
        public int Score { get; private set; }
        public int WordDistance { get; private set; }
        public int WindowWordCount { get; private set; }
        public int Start { get; private set; }
        public int End { get; private set; }
        public int[] Marks { get; private set; } = System.Array.Empty<int>();
        public int Flags { get; private set; }
        public bool LeadingEllipsis => (Flags & FlagLeadingEllipsis) != 0;
        public bool TrailingEllipsis => (Flags & FlagTrailingEllipsis) != 0;
        public bool IsShort(int contextWords) => WindowWordCount < contextWords;

        internal static Snippet Read(uint[] d, ref int i)
        {
            static int Clamp(uint v) => v > int.MaxValue ? int.MaxValue : (int)v;
            var s = new Snippet
            {
                Score = Clamp(d[i]), WordDistance = Clamp(d[i + 1]), WindowWordCount = (int)d[i + 2],
                Start = (int)d[i + 3], End = (int)d[i + 4], Flags = (int)d[i + 5],
            };
            int marks = (int)d[i + 6] * 3;
            i += 7;
            s.Marks = new int[marks];
            for (int m = 0; m < marks; m++) s.Marks[m] = (int)d[i + m];
            i += marks;
            return s;
        }
    }

    /// <summary>One <see cref="SearchSession.Next"/> batch.</summary>
    public sealed class HitBatch
    {
        public PlacedHit[] Hits { get; internal set; } = System.Array.Empty<PlacedHit>();
        /// <summary>No hit follows this batch.</summary>
        public bool Done { get; internal set; }
        /// <summary>Every hit is taken in.</summary>
        public bool Complete { get; internal set; }
        /// <summary>The group terms grew (read <see cref="SearchSession.TakeNewTerms"/>).</summary>
        public bool TermsChanged { get; internal set; }
        /// <summary>The counts, when they changed since the last batch (else null).</summary>
        public HitCounts? Counts { get; internal set; }
        public long HitsTakenIn { get; internal set; }
    }

    // ══ line index ══════════════════════════════════════════════════════════

    public sealed class IndexInfo
    {
        public long NumLines { get; internal set; }
        public bool Positions { get; internal set; }
        public bool KeepMarks { get; internal set; }
        public bool UserIndex { get; internal set; }
        /// <summary>The last commit's payload.</summary>
        public string? Payload { get; internal set; }
    }

    /// <summary>A line fed to the writer. The scope key (same-section) is the host's: given, or
    /// computed by the writer's section rule (a new section at each heading line; a footnote
    /// takes its anchor's, <see cref="SectionOf"/>).</summary>
    public struct LineDocument
    {
        public long LineId;
        public long Position;
        public long BookId;
        public string Text;
        public long? SectionOf;
        public long? ScopeKey;
        public bool NoCross;
    }

    /// <summary>A line index (library or user). Thread-safe; one search session per search.</summary>
    public sealed class SeforimIndex : IDisposable
    {
        private readonly Handle _handle;
        private readonly bool _owns;
        private readonly object _gate = new object();
        private NativeCancel? _current;
        private Handle? _vectors;

        private SeforimIndex(Handle handle, bool owns) { _handle = handle; _owns = owns; }
        internal static SeforimIndex Borrow(Handle handle) => new SeforimIndex(handle, false);
        internal ulong H => _handle.Value;

        public static string NativeVersion => NativeAbi.EngineVersion;

        public static SeforimIndex Create(string directory, IndexOptions? options = null) =>
            new SeforimIndex(new Handle(Native.Open(directory, (options ?? new IndexOptions()).CreateOptions("lines"))), true);

        public static SeforimIndex Open(string directory) =>
            new SeforimIndex(new Handle(Native.Open(directory, new Mp().Map().Field("kind", "lines").End())), true);

        public static bool Exists(string directory)
        {
            NativeAbi.EnsureLoaded();
            return Native.Call(0, Mp.Op("exists").Field("path", directory).End(), s => Native.One(s, "exists", (ref MpReader r) => r.Bool()));
        }

        /// <summary>The query with paired readings reduced to one reading.</summary>
        public static string ReducePairedReadings(string query)
        {
            NativeAbi.EnsureLoaded();
            return Native.Call(0, Mp.Op("reduce_paired_readings").Field("query", query ?? "").End(),
                s => Native.One(s, "query", (ref MpReader r) => r.Str()));
        }

        public IndexInfo GetInfo() => Native.Call(H, Mp.Op("info").End(), s =>
        {
            var r = new MpReader(s);
            var info = new IndexInfo();
            for (int n = r.Map(); n > 0; n--)
                switch (r.Str())
                {
                    case "num_lines": info.NumLines = r.Long(); break;
                    case "positions": info.Positions = r.Bool(); break;
                    case "keep_marks": info.KeepMarks = r.Bool(); break;
                    case "user_index": info.UserIndex = r.Bool(); break;
                    case "payload": info.Payload = r.StrOrNil(); break;
                    default: r.Skip(); break;
                }
            return info;
        });

        public long NumLines => Native.Call(H, Mp.Op("num_lines").End(), s => Native.One(s, "num_lines", (ref MpReader r) => r.Long()));

        /// <summary>Shows the latest commit (another writer's too) to later searches.</summary>
        public void Reload() => Native.Call(H, Mp.Op("reload").End());

        /// <summary>A line's stored scope key (tests; null: no such line).</summary>
        internal long? ScopeOf(long key) =>
            Native.Call(H, Mp.Op("scope_of").Field("key", key).End(), s => Native.One(s, "value", (ref MpReader r) => r.LongOrNil()));

        /// <summary>The scope key of a group's last line before a sort position (tests).</summary>
        internal long? ScopeBefore(long group, long sort) =>
            Native.Call(H, Mp.Op("scope_before").Field("group", group).Field("sort", sort).End(),
                s => Native.One(s, "value", (ref MpReader r) => r.LongOrNil()));

        /// <summary>Builds the FM-index sidecar (one segment: after MergeAndClose). True when one is in place.</summary>
        public bool BuildFmSidecar() => Native.Call(H, Mp.Op("fm_build").End(), s => Native.One(s, "built", (ref MpReader r) => r.Bool()));

        /// <summary>Starts the background merge to one segment (after per-book updates); with
        /// <paramref name="books"/> the merge also renumbers into that catalog order. True when one started.</summary>
        public bool StartBackgroundMerge(long[]? books = null)
        {
            var w = Mp.Op("merge_start");
            if (books != null) w.Key("books").Longs(books);
            return Native.Call(H, w.End(), s => Native.One(s, "started", (ref MpReader r) => r.Bool()));
        }

        /// <summary>Records a repack order the next background merge applies (resumed after a restart).</summary>
        public void RecordBackgroundMerge(long[] books) =>
            Native.Call(H, Mp.Op("merge_start").Key("books").Longs(books).Field("record", true).End());

        public bool BackgroundMergeRunning =>
            Native.Call(H, Mp.Op("merge_state").End(), s => Native.One(s, "running", (ref MpReader r) => r.Bool()));

        /// <summary>Waits for the background merge; throws its error.</summary>
        public void WaitBackgroundMerge() => Native.Call(H, Mp.Op("merge_wait").End());

        public bool HasFmSidecar => Native.Call(H, Mp.Op("fm_status").End(), s => Native.One(s, "has", (ref MpReader r) => r.Bool()));

        /// <summary>A writer with the engine's automatic memory / threads.</summary>
        public SeforimIndexWriter OpenWriter() => NewWriter(new Mp().Map().End());

        public SeforimIndexWriter OpenWriter(long heapBytes, int threads = 0, bool lowPriority = false)
        {
            if (threads <= 0) threads = Math.Min(Environment.ProcessorCount, 4);
            if (heapBytes <= 0) heapBytes = threads * 50_000_000L;
            return NewWriter(new Mp().Map().Field("auto", false).Field("heap_bytes", heapBytes).Field("threads", threads)
                .Field("low_priority", lowPriority).End());
        }

        private unsafe SeforimIndexWriter NewWriter(Mp opts)
        {
            byte[] o = opts.ToArray();
            ulong w;
            fixed (byte* p = o) Native.Check(Native.se_writer_new(H, p, (UIntPtr)o.Length, &w));
            return new SeforimIndexWriter(new Handle(w));
        }

        /// <summary>Cancels this index's latest search (a new search does it by itself).</summary>
        public void CancelCurrentSearch()
        {
            lock (_gate) _current?.Cancel();
        }

        /// <summary>A search, complete when it returns (every hit decided).</summary>
        public SearchSession Search(SearchOptions options, CancellationToken ct = default)
        {
            var s = SearchStreaming(options, ct);
            try { s.Pull(long.MaxValue); }
            catch { s.Dispose(); throw; }
            return s;
        }

        /// <summary>A streamed search: returns with the first page and the counts decided; the
        /// rest streams in (<see cref="SearchSession.Next"/>, <see cref="SearchSession.Pull"/>).
        /// A new search on this index cancels the previous one.</summary>
        public unsafe SearchSession SearchStreaming(SearchOptions options, CancellationToken ct = default, int firstPage = 100)
        {
            if (options == null) throw new ArgumentNullException(nameof(options));
            ct.ThrowIfCancellationRequested();
            var w = new Mp().Map().Key("search");
            options.Write(w);
            w.Field("fields", SearchSession.Fields(options.WithScores)).Field("first_page", Math.Max(0, firstPage)).End();
            byte[] req = w.ToArray();
            var cancel = new NativeCancel(ct);
            lock (_gate)
            {
                _current?.Cancel();
                _current = cancel;
            }
            try
            {
                ulong s;
                fixed (byte* p = req) Native.Check(Native.se_search_open(H, p, (UIntPtr)req.Length, cancel.Value, &s));
                return new SearchSession(new Handle(s), cancel, options.ContextWords);
            }
            catch
            {
                lock (_gate) if (_current == cancel) _current = null;
                cancel.Dispose();
                throw;
            }
        }

        /// <summary>An autocomplete session on this index.</summary>
        public CompletionSession Completion(CompletionOptions options)
        {
            if (options == null) throw new ArgumentNullException(nameof(options));
            var w = Mp.Op("completion_open").Key("options");
            options.Write(w);
            ulong h = Native.Call(H, w.End(), s => Native.One(s, "handle", (ref MpReader r) => r.ULong()));
            return new CompletionSession(new Handle(h));
        }

        // ── user indexes ──

        /// <summary>Attaches user indexes: one search over their union (empty detaches).</summary>
        public void AttachUserIndexes(IReadOnlyList<UserSpaceIndex> users)
        {
            var w = Mp.Op("attach_users").Key("users").Array();
            foreach (var u in users) w.ULong(u.Index.H);
            Native.Call(H, w.End().End());
        }

        public IReadOnlyList<UserDocumentInfo> Documents() => Native.Call(H, Mp.Op("documents").End(), s =>
        {
            var r = new MpReader(s);
            int n = r.Array();
            var list = new List<UserDocumentInfo>(n);
            for (; n > 0; n--)
            {
                var d = new UserDocumentInfo();
                for (int k = r.Map(); k > 0; k--)
                    switch (r.Str())
                    {
                        case "path": d.Path = r.Str(); break;
                        case "stamp": d.Stamp = r.Str(); break;
                        case "book_id": d.BookId = (long)r.ULong(); break;
                        case "lines": d.Lines = r.Long(); break;
                        case "stored": d.Stored = r.Bool(); break;
                        default: r.Skip(); break;
                    }
                list.Add(d);
            }
            return (IReadOnlyList<UserDocumentInfo>)list;
        });

        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) =>
            Native.Call(H, Mp.Op("line_sources").Key("ids").Longs(lineIds).End(), s =>
            {
                var r = new MpReader(s);
                int n = r.Array();
                var list = new List<UserLineSource?>(n);
                for (; n > 0; n--)
                {
                    if (r.Nil()) { list.Add(null); continue; }
                    var d = new UserLineSource();
                    for (int k = r.Map(); k > 0; k--)
                        switch (r.Str())
                        {
                            case "path": d.Path = r.Str(); break;
                            case "locator": d.Locator = r.Long(); break;
                            case "line": d.Line = r.Long(); break;
                            case "stored": d.Stored = r.Bool(); break;
                            default: r.Skip(); break;
                        }
                    list.Add(d);
                }
                return (IReadOnlyList<UserLineSource?>)list;
            });

        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) =>
            Native.Call(H, Mp.Op("line_texts").Key("ids").Longs(lineIds).End(), s =>
            {
                var r = new MpReader(s);
                int n = r.Array();
                var list = new List<string?>(n);
                for (; n > 0; n--) list.Add(r.StrOrNil());
                return (IReadOnlyList<string?>)list;
            });

        // ── Otzaria's vector set (semantic search for Otzaria libraries) ──

        /// <summary>Opens Otzaria's vector set on this index (replaces an open one).</summary>
        public void OpenVectors(string path)
        {
            CloseVectors();
            ulong v = Native.SemOpen("vectors", path, new Mp().Map().Key("index").ULong(H).End());
            lock (_gate) _vectors = new Handle(v);
        }

        public void CloseVectors()
        {
            Handle? v;
            lock (_gate) { v = _vectors; _vectors = null; }
            v?.Dispose();
        }

        private ulong Vectors
        {
            get
            {
                lock (_gate)
                    if (_vectors != null && _vectors.IsOpen) return _vectors.Value;
                throw new SeforimEngineException("no vector set is open (OpenVectors)");
            }
        }

        /// <summary>The open vector set's info (decoded once; null when none is open).</summary>
        public IReadOnlyDictionary<string, object?>? VectorsInfo()
        {
            ulong v;
            lock (_gate) { if (_vectors == null || !_vectors.IsOpen) return null; v = _vectors.Value; }
            return Native.SemCall(v, Mp.Op("info").End(), 0, s => new MpReader(s).Value() as IReadOnlyDictionary<string, object?>);
        }

        /// <summary>The library changed: the set re-reads its line mapping.</summary>
        public void VectorsLibraryChanged() => Native.SemCall(Vectors, Mp.Op("library_changed").End(), 0, _ => 0);

        /// <summary>Host rows a semantic search asked for (<see cref="OtzariaSemanticResult.NeedRows"/>).</summary>
        public void AddVectorRows(IList<VectorRow> rows)
        {
            var w = Mp.Op("add_rows").Key("args");
            VectorRow.WriteRows(w, rows);
            Native.SemCall(Vectors, w.End(), 0, _ => 0);
        }

        public OtzariaSemanticResult SemanticSearch(float[] query, OtzariaSemanticOptions? options = null, CancellationToken ct = default)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            options ??= new OtzariaSemanticOptions();
            var w = Mp.Op("search").Key("args").Map().Key("query").Floats(query).Key("options").Map()
                .Field("k", options.K).Field("threads", options.Threads);
            if (options.Books != null) w.Key("books").Longs(options.Books);
            w.End().End().End();
            using var cancel = new NativeCancel(ct);
            return Native.SemCall(Vectors, w, cancel.Value, s =>
            {
                var r = new MpReader(s);
                var res = new OtzariaSemanticResult();
                for (int n = r.Map(); n > 0; n--)
                    switch (r.Str())
                    {
                        case "vectors": res.Vectors = r.Long(); break;
                        case "unmapped": res.Unmapped = r.Long(); break;
                        case "need_rows": res.NeedRows.AddRange(r.Longs()); break;
                        case "hits":
                            for (int k = r.Array(); k > 0; k--)
                            {
                                var h = new OtzariaSemanticHit();
                                for (int m = r.Map(); m > 0; m--)
                                    switch (r.Str())
                                    {
                                        case "line_id": h.LineId = r.Long(); break;
                                        case "book_id": h.BookId = r.Long(); break;
                                        case "score": h.Score = r.Double(); break;
                                        case "chunk": h.Chunk = r.Long(); break;
                                        default: r.Skip(); break;
                                    }
                                res.Hits.Add(h);
                            }
                            break;
                        default: r.Skip(); break;
                    }
                return res;
            });
        }

        /// <summary>Installs a downloaded vector segment (Otzaria's sidecar install; the app downloads).</summary>
        public static void InstallVectors(string setDir, string segment, string manifestJson, string? publishedSha256,
                                          string? modelJson, CancellationToken ct = default)
        {
            NativeAbi.EnsureLoaded();
            var w = Mp.Op("vectors_install").Key("args").Map().Field("set_dir", setDir).Field("segment", segment)
                .Field("manifest", manifestJson);
            if (!string.IsNullOrEmpty(publishedSha256)) w.Field("published_sha256", publishedSha256!);
            if (!string.IsNullOrEmpty(modelJson)) w.Field("model_json", modelJson!);
            using var cancel = new NativeCancel(ct);
            Native.SemCall(0, w.End().End(), cancel.Value, _ => 0);
        }

        /// <summary>Compacts the vector set with the default policy.</summary>
        public static void CompactVectors(string setDir, CancellationToken ct = default)
        {
            NativeAbi.EnsureLoaded();
            using var cancel = new NativeCancel(ct);
            Native.SemCall(0, Mp.Op("vectors_compact").Key("args").Map().Field("set_dir", setDir).End().End(), cancel.Value, _ => 0);
        }

        public void Dispose()
        {
            CloseVectors();
            if (_owns) _handle.Dispose();
        }
    }

    /// <summary>Feeds a line index. Lines are queued in packed batches and sent before any other
    /// writer call; an add's error surfaces at that send.</summary>
    public sealed unsafe class SeforimIndexWriter : IDisposable
    {
        private const int FeedLines = 4096;
        private const int FeedBytes = 4 << 20;
        private readonly Handle _handle;
        private readonly ScopeKeys _scopeKeys;
        private byte[] _records = new byte[8 + 48 * 256];
        private byte[] _texts = new byte[64 * 1024];
        private int _count, _textLen;
        private DocumentScopes? _openDocument;

        internal SeforimIndexWriter(Handle handle)
        {
            _handle = handle;
            _scopeKeys = new ScopeKeys(k => ScopeQuery(Mp.Op("scope_of").Field("key", k).End()),
                (g, p) => ScopeQuery(Mp.Op("scope_before").Field("group", g).Field("sort", p).End()));
        }

        private ulong W => _handle.Value;

        /// <summary>The scope key of the last line added (tests).</summary>
        internal long LastScopeKey { get; private set; }

        public long MemoryBudgetPerThread =>
            Native.WriterOp(W, Mp.Op("memory_budget").End(), s => Native.One(s, "bytes", (ref MpReader r) => r.Long()));

        public void Add(in LineDocument line)
        {
            string text = line.Text ?? "";
            long scope = _scopeKeys.Next(line.LineId, line.BookId, line.Position, text, line.SectionOf, line.ScopeKey);
            LastScopeKey = scope;
            int textBytes = Encoding.UTF8.GetByteCount(text);
            if (_textLen + textBytes > _texts.Length) System.Array.Resize(ref _texts, Math.Max(_texts.Length * 2, _textLen + textBytes));
            if (textBytes > 0) Encoding.UTF8.GetBytes(text, 0, text.Length, _texts, _textLen);
            int at = 8 + 48 * _count;
            if (at + 48 > _records.Length) System.Array.Resize(ref _records, _records.Length * 2);
            var rec = new Span<byte>(_records, at, 48);
            BinaryPrimitives.WriteUInt64LittleEndian(rec, checked((ulong)line.LineId));
            BinaryPrimitives.WriteUInt64LittleEndian(rec.Slice(8), checked((ulong)line.Position));
            BinaryPrimitives.WriteUInt64LittleEndian(rec.Slice(16), checked((ulong)line.BookId));
            BinaryPrimitives.WriteUInt64LittleEndian(rec.Slice(24), checked((ulong)scope));
            BinaryPrimitives.WriteUInt64LittleEndian(rec.Slice(32), (ulong)textBytes);
            BinaryPrimitives.WriteUInt32LittleEndian(rec.Slice(40), (line.NoCross ? 1u : 0u) | 2u);   // no-cross, has scope key
            BinaryPrimitives.WriteUInt32LittleEndian(rec.Slice(44), 0);
            _textLen += textBytes;
            _count++;
            _scopeKeys.Accept();
            if (_count >= FeedLines || _textLen >= FeedBytes) Flush();
        }

        /// <summary>Sends the queued lines.</summary>
        private void Flush()
        {
            if (_count == 0) return;
            BinaryPrimitives.WriteUInt64LittleEndian(new Span<byte>(_records, 0, 8), (ulong)_count);
            int recBytes = 8 + 48 * _count;
            var all = new byte[recBytes + _textLen];
            Buffer.BlockCopy(_records, 0, all, 0, recBytes);
            Buffer.BlockCopy(_texts, 0, all, recBytes, _textLen);
            _count = 0;
            _textLen = 0;
            fixed (byte* p = all) Native.Check(Native.se_writer_feed(W, 2, p, (UIntPtr)all.Length));
        }

        private long? ScopeQuery(Mp req) =>
            Native.WriterOp(W, req, s => Native.One(s, "value", (ref MpReader r) => r.LongOrNil()));

        private void Op(Mp req)
        {
            Flush();
            Native.WriterOp(W, req, _ => 0);
        }

        public void Delete(long lineId) => Op(Mp.Op("delete").Field("line_id", lineId).End());

        /// <summary>Deletes every line of a book (a build skips a book it could not read).</summary>
        public void DeleteBook(long bookId)
        {
            Op(Mp.Op("delete_book").Field("book_id", bookId).End());
            _scopeKeys.GroupDeleted(bookId);
        }

        /// <summary>Drops the work since the last commit; the writer stays open.</summary>
        public void Rollback()
        {
            _count = 0;
            _textLen = 0;
            try { Op(Mp.Op("rollback").End()); }
            finally { _scopeKeys.Reset(); _openDocument = null; }   // the queued lines are gone either way
        }

        /// <summary>Makes the lines added so far searchable on this index handle, no commit.</summary>
        public void Refresh() => Op(Mp.Op("refresh").End());

        public void Commit(string? payload = null)
        {
            Flush();
            var w = new Mp().Map();
            if (payload != null) w.Field("payload", payload);
            Save(0, w.End());
        }

        /// <summary>Merges to one segment and closes the writer.</summary>
        public void MergeAndClose()
        {
            Flush();
            try { Save(1, new Mp().Map().End()); }
            finally { _handle.Detach(); }   // consumed by the engine, even on error
        }

        private void Save(uint mode, Mp opts)
        {
            byte[] o = opts.ToArray();
            Native.Bytes b;
            fixed (byte* p = o) Native.Check(Native.se_writer_save(W, mode, p, (UIntPtr)o.Length, 0, &b));
            Native.Free(b);
        }

        /// <summary>Otzaria's chunk keys of a book (its vectors' map to lines), from its raw rows.</summary>
        public void BookChunkKeys(IList<VectorRow> rows)
        {
            Flush();
            var w = Mp.Op("chunk_keys");
            w.Key("line_ids").Array();
            foreach (var r in rows) w.Long(r.LineId);
            w.End().Key("rows").Array();
            foreach (var r in rows) w.Bin(r.Content);   // raw content as stored (ABI 75)
            w.End().Key("notes");
            VectorRow.WriteNotes(w, rows);
            Native.WriterOp(W, w.End(), _ => 0);
        }

        // ── user documents ──

        /// <summary>Puts a user document whole (replacing its earlier version); returns its book id.</summary>
        public long PutDocument(string path, string stamp, IReadOnlyList<UserDocumentLine> lines, bool storeText = true)
        {
            Flush();
            var w = Mp.Op("put_document").Key("document").Map().Field("path", path).Field("stamp", stamp ?? "")
                .Field("store_text", storeText).Key("lines");
            new DocumentScopes().Write(w, lines);
            return Native.WriterOp(W, w.End().End(), s => Native.One(s, "book_id", (ref MpReader r) => r.Long()));
        }

        /// <summary>Starts a streamed document put (lines in batches with <see cref="AddDocumentLines"/>).</summary>
        public long BeginDocument(string path, string stamp, bool storeText = true)
        {
            Flush();
            long id = Native.WriterOp(W, Mp.Op("doc_begin").Key("document").Map().Field("path", path).Field("stamp", stamp ?? "")
                .Field("store_text", storeText).End().End(), s => Native.One(s, "book_id", (ref MpReader r) => r.Long()));
            _openDocument = new DocumentScopes();
            return id;
        }

        public long AddDocumentLines(IReadOnlyList<UserDocumentLine> batch)
        {
            var scopes = _openDocument ?? throw new InvalidOperationException("no open document: BeginDocument first");
            var w = Mp.Op("doc_lines").Key("lines");
            scopes.Write(w, batch);
            return Native.WriterOp(W, w.End(), s => Native.One(s, "lines", (ref MpReader r) => r.Long()));
        }

        public long EndDocument()
        {
            long n = Native.WriterOp(W, Mp.Op("doc_end").End(), s => Native.One(s, "lines", (ref MpReader r) => r.Long()));
            _openDocument = null;
            return n;
        }

        public int DeleteDocuments(IEnumerable<string> paths)
        {
            Flush();
            return (int)Native.WriterOp(W, Mp.Op("delete_documents").Key("paths").Strs(paths).End(),
                s => Native.One(s, "deleted", (ref MpReader r) => r.Long()));
        }

        /// <summary>A user document's scope keys: a new scope at each heading line and wherever
        /// the host's section changes.</summary>
        private sealed class DocumentScopes
        {
            private readonly ScopeKeys _scopes = new ScopeKeys(_ => null, (_, __) => null);
            private long _next;
            private long? _lastSection;

            public void Write(Mp w, IReadOnlyList<UserDocumentLine> lines)
            {
                w.Array();
                foreach (var l in lines)
                {
                    long i = _next++;
                    bool sectionChange = i > 0 && l.SectionId != _lastSection;
                    _lastSection = l.SectionId;
                    long scope = _scopes.Next(i, 0, i, l.Text, null, sectionChange ? i : (long?)null);
                    _scopes.Accept();
                    w.Map().Field("text", l.Text ?? "").Field("locator", l.Locator);
                    if (scope != i) w.Field("scope_key", scope);
                    if (l.NoCross) w.Field("no_cross", true);
                    w.End();
                }
                w.End();
            }
        }

        /// <summary>Drops the uncommitted work and closes.</summary>
        public void Dispose() => _handle.Dispose();
    }

    /// <summary>
    /// The scope key of each line a writer is fed (same-section search: the lines sharing a
    /// key form one scope). Since C ABI 44 the engine computes no sections: this is the host
    /// rule (Otzaria's sections), one state machine per writer, fed in feed order. A new scope
    /// starts at each heading line (text starting with <c>&lt;h</c>); a plain line continues
    /// its group's last scope; a line with an anchor (a footnote) takes its anchor's scope.
    /// The shared cases <c>testdata/scope_keys.json</c> keep it identical to the Dart and
    /// KitveiHakodesh ports. The two index lookups (the last commit) are injected.
    /// </summary>
    internal sealed class ScopeKeys
    {
        private readonly Func<long, long?> _scopeOf;
        private readonly Func<long, long, long?> _scopeBefore;

        private bool _hasLast;
        private long _lastGroup;
        private long _lastKey;
        private Dictionary<long, long> _current = new Dictionary<long, long>();
        private Dictionary<long, long> _previous = new Dictionary<long, long>();
        private bool _started;
        private readonly HashSet<long> _deleted = new HashSet<long>();

        /// <param name="scopeOf">The stored scope key of a line id as of the last commit, or null.</param>
        /// <param name="scopeBefore">The stored scope key of the group's line with the greatest sort
        /// value below the given one as of the last commit, or null.</param>
        public ScopeKeys(Func<long, long?> scopeOf, Func<long, long, long?> scopeBefore)
        {
            _scopeOf = scopeOf ?? throw new ArgumentNullException(nameof(scopeOf));
            _scopeBefore = scopeBefore ?? throw new ArgumentNullException(nameof(scopeBefore));
        }

        private long _pendingId, _pendingGroup, _pendingKey;
        private bool _pendingAnchor, _pendingNewGroup;

        /// <summary>The key of the next line fed. <paramref name="given"/> (the caller's own key)
        /// is returned as is and recorded exactly as a computed key. Nothing is recorded until
        /// <see cref="Accept"/>: a line the engine refuses leaves the rule as it was.</summary>
        public long Next(long id, long group, long sort, string? text, long? anchor, long? given = null)
        {
            bool newGroup = !_hasLast || _lastGroup != group;
            long key;
            if (given.HasValue)
            {
                key = given.Value;
            }
            else if (anchor.HasValue)
            {
                // a new group: the current map becomes the previous one, the new current is empty
                bool known = newGroup
                    ? _current.TryGetValue(anchor.Value, out key)
                    : _current.TryGetValue(anchor.Value, out key) || _previous.TryGetValue(anchor.Value, out key);
                if (!known) key = _scopeOf(anchor.Value) ?? id;
            }
            else if (IsHeading(text))
            {
                key = id;
            }
            else if (!newGroup)
            {
                key = _lastKey;
            }
            else if (!_started && !_deleted.Contains(group))
            {
                key = _scopeBefore(group, sort) ?? id;
            }
            else
            {
                key = id;
            }
            _pendingId = id;
            _pendingGroup = group;
            _pendingKey = key;
            _pendingAnchor = anchor.HasValue;
            _pendingNewGroup = newGroup;
            return key;
        }

        /// <summary>The line of the last <see cref="Next"/> was queued: record it.</summary>
        public void Accept()
        {
            if (_pendingNewGroup)
            {
                var freed = _previous;
                _previous = _current;
                freed.Clear();
                _current = freed;
            }
            _started = true;
            _current[_pendingId] = _pendingKey;
            if (!_pendingAnchor)
            {
                _hasLast = true;
                _lastGroup = _pendingGroup;
                _lastKey = _pendingKey;
            }
            else if (_pendingNewGroup)
            {
                _hasLast = true;
                _lastGroup = _pendingGroup;
                _lastKey = _pendingId;
            }
        }

        /// <summary>The writer queued the deletion of a group's lines.</summary>
        public void GroupDeleted(long group) => _deleted.Add(group);

        /// <summary>A rollback: everything is forgotten, as in a new writer.</summary>
        public void Reset()
        {
            _hasLast = false;
            _lastGroup = 0;
            _lastKey = 0;
            _current.Clear();
            _previous.Clear();
            _started = false;
            _deleted.Clear();
        }

        /// <summary>A heading line: the text starts with the two chars <c>&lt;h</c> (ordinal,
        /// case-sensitive, no trimming).</summary>
        internal static bool IsHeading(string? text) =>
            text != null && text.Length >= 2 && text[0] == '<' && text[1] == 'h';
    }

    /// <summary>One search: hits streamed in the search's order, counts and the first page from
    /// the same pass, locate on demand. Calls on one session run one at a time.</summary>
    public sealed unsafe class SearchSession : IDisposable
    {
        private const uint FPosition = 1, FLine = 2, FBook = 4, FNext = 8, FScore = 16, FWindow = 32;
        private readonly Handle _handle;
        private readonly NativeCancel _cancel;

        internal static long Fields(bool scores) => FPosition | FLine | FBook | FNext | (scores ? FScore : 0);

        internal SearchSession(Handle handle, NativeCancel cancel, int contextWords)
        {
            _handle = handle;
            _cancel = cancel;
            ContextWords = contextWords;
            try { State(); }
            catch { Dispose(); throw; }
        }

        private ulong S => _handle.Value;
        public int ContextWords { get; }
        /// <summary>Hits taken in so far.</summary>
        public long HitCount { get; private set; }
        /// <summary>Every hit is taken in.</summary>
        public bool IsComplete { get; private set; }

        /// <summary>Cancels this search (any thread).</summary>
        public void Cancel() => _cancel.Cancel();

        /// <summary>Hits taken in and completeness, from an empty page's header.</summary>
        private void State()
        {
            var b = Native.SessionCall(S, Mp.Op("page").Field("offset", 0).Field("count", 0).End(), s => ReadBatch(s));
            HitCount = b.HitsTakenIn;
            IsComplete = b.Complete;
        }

        /// <summary>Waits until at least <paramref name="minHits"/> hits are in or the search is
        /// complete (-1: no time limit). True when complete.</summary>
        public bool Pull(long minHits, int timeoutMs = -1)
        {
            if (IsComplete) return true;
            Native.SessionCall(S, Mp.Op("pull").Field("min_hits", Math.Max(0, minHits)).Field("timeout_ms", timeoutMs).End(), _ => 0);
            State();
            return IsComplete;
        }

        /// <summary>The next hits after the session's cursor (blocks until <paramref name="maxHits"/>
        /// more are decided or the search is complete; 0 = the ones in, no wait).</summary>
        public HitBatch Next(int maxHits)
        {
            Native.Bytes b;
            Native.Check(Native.se_next(S, (ulong)Math.Max(0, maxHits), &b));
            var batch = Native.Take(b, s => ReadBatch(s));
            HitCount = Math.Max(HitCount, batch.HitsTakenIn);
            IsComplete |= batch.Complete;
            return batch;
        }

        /// <summary>Hits <c>[offset, offset + count)</c> among those taken in.</summary>
        public PlacedHit[] GetHits(long offset, int count)
        {
            if (count <= 0 || offset >= HitCount) return System.Array.Empty<PlacedHit>();
            return Native.SessionCall(S, Mp.Op("page").Field("offset", offset).Field("count", count).End(), s => ReadBatch(s)).Hits;
        }

        /// <summary>Every hit, pulled page by page.</summary>
        public IEnumerable<PlacedHit> AllHits(int pageSize = 4096)
        {
            for (long offset = 0; ; offset += pageSize)
            {
                if (offset + pageSize > HitCount) Pull(offset + pageSize);
                if (offset >= HitCount) yield break;
                foreach (var hit in GetHits(offset, pageSize)) yield return hit;
            }
        }

        private static HitBatch ReadBatch(ReadOnlySpan<byte> s)
        {
            if (s.Length < 48 || BinaryPrimitives.ReadUInt32LittleEndian(s) != 0x31424553) throw new FormatException("not a hit batch");
            int at = BinaryPrimitives.ReadUInt16LittleEndian(s.Slice(4));
            int flags = BinaryPrimitives.ReadUInt16LittleEndian(s.Slice(6));
            int n = checked((int)BinaryPrimitives.ReadUInt32LittleEndian(s.Slice(8)));
            uint mask = BinaryPrimitives.ReadUInt32LittleEndian(s.Slice(12));
            long hitsIn = (long)BinaryPrimitives.ReadUInt64LittleEndian(s.Slice(24));
            int tail = checked((int)BinaryPrimitives.ReadUInt32LittleEndian(s.Slice(40)));
            ReadOnlySpan<byte> pos = default, line = default, book = default, next = default, score = default;
            if ((mask & FPosition) != 0) { pos = s.Slice(at, 8 * n); at += 8 * n; }
            if ((mask & FLine) != 0) { line = s.Slice(at, 8 * n); at += 8 * n; }
            if ((mask & FBook) != 0) { book = s.Slice(at, 8 * n); at += 8 * n; }
            if ((mask & FNext) != 0) { next = s.Slice(at, 8 * n); at += 8 * n; }
            if ((mask & FScore) != 0) { score = s.Slice(at, 4 * n); at += (4 * n + 7) & ~7; }
            if ((mask & FWindow) != 0) at += (12 * n + 7) & ~7;
            var hits = new PlacedHit[n];
            for (int i = 0; i < n; i++)
            {
                ulong nx = next.IsEmpty ? ulong.MaxValue : BinaryPrimitives.ReadUInt64LittleEndian(next.Slice(8 * i));
                float? sc = null;
                if (!score.IsEmpty)
                {
                    uint u = BinaryPrimitives.ReadUInt32LittleEndian(score.Slice(4 * i));
                    float f = *(float*)&u;
                    if (!float.IsNaN(f)) sc = f;
                }
                hits[i] = new PlacedHit(
                    pos.IsEmpty ? 0 : (long)BinaryPrimitives.ReadUInt64LittleEndian(pos.Slice(8 * i)),
                    line.IsEmpty ? 0 : (long)BinaryPrimitives.ReadUInt64LittleEndian(line.Slice(8 * i)),
                    book.IsEmpty ? 0 : (long)BinaryPrimitives.ReadUInt64LittleEndian(book.Slice(8 * i)),
                    nx == ulong.MaxValue ? (long?)null : (long)nx, sc);
            }
            var batch = new HitBatch
            {
                Hits = hits, HitsTakenIn = hitsIn, Done = (flags & 1) != 0, TermsChanged = (flags & 4) != 0, Complete = (flags & 16) != 0,
            };
            if ((flags & 2) != 0 && tail > 0)
            {
                var r = new MpReader(s.Slice(at, tail));
                batch.Counts = HitCounts.Read(ref r);
            }
            return batch;
        }

        /// <summary>The counts so far (exact once every hit is in; never shrink).</summary>
        public HitCounts GetCounts() => Native.SessionCall(S, Mp.Op("counts").End(), s => { var r = new MpReader(s); return HitCounts.Read(ref r); });

        public SearchInfo GetInfo() => Native.SessionCall(S, Mp.Op("info").End(), s => { var r = new MpReader(s); return SearchInfo.Read(ref r); });

        /// <summary>True when the counts need the hits' texts (an index without positions and a
        /// rule only the text decides): locate the hits to count them.</summary>
        public bool CountNeedsText =>
            Native.SessionCall(S, Mp.Op("count_needs_text").End(), s => Native.One(s, "needs_text", (ref MpReader r) => r.Bool()));

        /// <summary>Each group's matched terms so far.</summary>
        public List<List<string>> GetGroupTerms() => Native.SessionCall(S, Mp.Op("group_terms").End(), s =>
        {
            var r = new MpReader(s);
            int n = r.Array();
            var list = new List<List<string>>(n);
            for (; n > 0; n--) list.Add(r.Strs());
            return list;
        });

        /// <summary>The terms matched since the last call (term ids continue the earlier ones).</summary>
        public List<string> TakeNewTerms() => Native.SessionCall(S, Mp.Op("take_new_terms").End(), s => new MpReader(s).Strs());

        /// <summary>Locates hits given as their lines: one window per hit (null: no match).</summary>
        public Snippet?[] LocateLines(IReadOnlyList<HitLines> hits)
        {
            var results = new Snippet?[hits.Count];
            if (hits.Count == 0) return results;
            var w = Mp.Op("locate_lines").Key("hits").Array();
            foreach (var h in hits)
            {
                w.Map().Field("hit", h.HitIndex).Key("lines").Array();
                foreach (var (id, text) in h.Lines) w.Array().Long(id).Str(text ?? "").End();
                w.End().End();
            }
            uint[] d = Native.SessionCall(S, w.End().End(), s => Native.U32s(s));
            int at = 0;
            for (int i = 0; i < results.Length; i++)
            {
                if (d[at++] == 0) continue;
                results[i] = Snippet.Read(d, ref at);
            }
            return results;
        }

        /// <summary>The token positions of each listed line's match, from the index (positions
        /// index only); null for a line with none.</summary>
        public int[]?[] HitPositions(IReadOnlyList<long> lineIds)
        {
            var results = new int[]?[lineIds.Count];
            if (lineIds.Count == 0) return results;
            uint[] d = Native.SessionCall(S, Mp.Op("hit_positions").Key("line_ids").Longs(lineIds).End(), s => Native.U32s(s));
            int at = 0;
            for (int i = 0; i < results.Length; i++)
            {
                uint count = d[at++];
                if (count == uint.MaxValue) continue;
                var p = new int[count];
                for (int k = 0; k < p.Length; k++) p[k] = (int)d[at++];
                results[i] = p;
            }
            return results;
        }

        public void Dispose()
        {
            _handle.Dispose();
            _cancel.Dispose();
        }
    }

    // ══ completion ══════════════════════════════════════════════════════════

    public sealed class CompletionRank
    {
        public IReadOnlyList<long>? Books { get; set; }
        public IReadOnlyList<(long From, long To)>? PositionRanges { get; set; }
    }

    public sealed class CompletionOptions
    {
        public IReadOnlyList<CompletionRank> Ranks { get; set; } = System.Array.Empty<CompletionRank>();
        public int LineLimit { get; set; } = 50;
        public int MinWords { get; set; } = 2;
        public int MaxWords { get; set; } = 8;
        public long WorkLimit { get; set; } = 2_000_000;

        internal void Write(Mp w)
        {
            w.Map().Key("ranks").Array();
            foreach (var r in Ranks.Count == 0 ? new[] { new CompletionRank() } : Ranks)
            {
                w.Map().Key("books");
                if (r.Books == null) w.Nil(); else w.Longs(r.Books);
                w.Key("position_ranges");
                if (r.PositionRanges == null) w.Nil();
                else
                {
                    w.Array();
                    foreach (var (from, to) in r.PositionRanges) w.Array().Long(from).Long(to).End();
                    w.End();
                }
                w.End();
            }
            w.End().Field("line_limit", LineLimit).Field("min_words", MinWords).Field("max_words", MaxWords)
                .Field("work_limit", WorkLimit).End();
        }
    }

    public enum CompletionStepKind { NeedTexts, Found, TooMany, Paused, Open, None }

    public sealed class Completion
    {
        public long LineId { get; internal set; }
        public int Rank { get; internal set; }
        public int Utf16Start { get; internal set; }
        public int Utf16End { get; internal set; }
        public IReadOnlyList<string> Words { get; internal set; } = System.Array.Empty<string>();
        public int Places { get; internal set; }
    }

    public sealed class CompletionStep
    {
        public CompletionStepKind Kind { get; internal set; }
        public IReadOnlyList<long> LineIds { get; internal set; } = System.Array.Empty<long>();
        public Completion? Completion { get; internal set; }
    }

    /// <summary>Autocomplete: set the typed text, then call Next; it asks for line texts
    /// (NeedTexts) and finds completions.</summary>
    public sealed class CompletionSession : IDisposable
    {
        private readonly Handle _handle;
        internal CompletionSession(Handle handle) { _handle = handle; }

        public void SetText(string text) => Native.Call(_handle.Value, Mp.Op("set_text").Field("text", text ?? "").End());

        public void AddTexts(IEnumerable<(long LineId, string? Text)> texts)
        {
            var w = Mp.Op("add_texts");
            var missing = new List<long>();
            w.Key("texts").Array();
            foreach (var (id, text) in texts)
                if (text == null) missing.Add(id);
                else w.Array().Long(id).Str(text).End();
            w.End().Key("missing").Longs(missing);
            Native.Call(_handle.Value, w.End());
        }

        public CompletionStep Next(CancellationToken ct = default)
        {
            ct.ThrowIfCancellationRequested();
            using var cancel = new NativeCancel(ct);
            return Native.Call(_handle.Value, Mp.Op("next").Key("cancel").ULong(cancel.Value).End(), s =>
            {
                var r = new MpReader(s);
                var step = new CompletionStep { Kind = CompletionStepKind.None };
                for (int n = r.Map(); n > 0; n--)
                    switch (r.Str())
                    {
                        case "kind":
                            switch (r.Str())
                            {
                                case "need_texts": step.Kind = CompletionStepKind.NeedTexts; break;
                                case "found": step.Kind = CompletionStepKind.Found; break;
                                case "too_many": step.Kind = CompletionStepKind.TooMany; break;
                                case "paused": step.Kind = CompletionStepKind.Paused; break;
                                case "open": step.Kind = CompletionStepKind.Open; break;
                                default: step.Kind = CompletionStepKind.None; break;
                            }
                            break;
                        case "line_ids": step.LineIds = r.Longs(); break;
                        case "completion":
                            var c = new Completion();
                            for (int k = r.Map(); k > 0; k--)
                                switch (r.Str())
                                {
                                    case "line_id": c.LineId = r.Long(); break;
                                    case "rank": c.Rank = (int)r.Long(); break;
                                    case "utf16_start": c.Utf16Start = (int)r.Long(); break;
                                    case "utf16_end": c.Utf16End = (int)r.Long(); break;
                                    case "words": c.Words = r.Strs(); break;
                                    case "places": c.Places = (int)r.Long(); break;
                                    default: r.Skip(); break;
                                }
                            step.Completion = c;
                            break;
                        default: r.Skip(); break;
                    }
                return step;
            });
        }

        public void Dispose() => _handle.Dispose();
    }

    // ══ user indexes ════════════════════════════════════════════════════════

    public readonly struct UserDocumentLine
    {
        public UserDocumentLine(string text, long locator = 0, long? sectionId = null, bool noCross = false)
        {
            Text = text; Locator = locator; SectionId = sectionId; NoCross = noCross;
        }
        public string Text { get; }
        /// <summary>The host's locator (e.g. a 1-based PDF page).</summary>
        public long Locator { get; }
        /// <summary>The host's section: a change starts a new same-section scope.</summary>
        public long? SectionId { get; }
        public bool NoCross { get; }
    }

    public sealed class UserDocumentInfo
    {
        public string Path { get; internal set; } = "";
        public string Stamp { get; internal set; } = "";
        public long BookId { get; internal set; }
        public long Lines { get; internal set; }
        public bool Stored { get; internal set; }
    }

    public sealed class UserLineSource
    {
        public string Path { get; internal set; } = "";
        public long Locator { get; internal set; }
        public long Line { get; internal set; }
        public bool Stored { get; internal set; }
    }

    /// <summary>A user index (the user's own documents), searched alone or in a set.</summary>
    public sealed class UserSpaceIndex : IDisposable
    {
        private readonly Handle _handle;
        private UserSpaceIndex(Handle handle) { _handle = handle; Index = SeforimIndex.Borrow(handle); }

        /// <summary>The index for search and writers.</summary>
        public SeforimIndex Index { get; }

        public static UserSpaceIndex Create(string directory, IndexOptions? options = null) =>
            new UserSpaceIndex(new Handle(Native.Open(directory, (options ?? new IndexOptions()).CreateOptions("user"))));

        public static UserSpaceIndex Open(string directory) =>
            new UserSpaceIndex(new Handle(Native.Open(directory, new Mp().Map().Field("kind", "user").End())));

        /// <summary>Opens, or creates when the stored schema lacks this profile's fields or the
        /// format needs a rebuild.</summary>
        public static UserSpaceIndex OpenOrRebuild(string directory, IndexOptions options, out bool rebuilt)
        {
            rebuilt = false;
            if (!HasFieldsOf(directory, options)) { rebuilt = true; return Create(directory, options); }
            try { return Open(directory); }
            catch (SeforimEngineException e) when (e.NeedsRebuild) { rebuilt = true; return Create(directory, options); }
        }

        private static bool HasFieldsOf(string directory, IndexOptions options)
        {
            string file = System.IO.Path.Combine(directory, "schema_spec.json");
            if (!System.IO.File.Exists(file)) return true;
            var stored = new List<string>();
            foreach (System.Text.RegularExpressions.Match m in System.Text.RegularExpressions.Regex.Matches(
                         System.IO.File.ReadAllText(file), "\"name\"\\s*:\\s*\"([^\"]*)\""))
                stored.Add(m.Groups[1].Value);
            var wanted = options.FieldNames();
            if (stored.Count < wanted.Count) return false;
            for (int i = 0; i < wanted.Count; i++)
                if (!string.Equals(stored[i], wanted[i], StringComparison.Ordinal)) return false;
            return true;
        }

        /// <summary>A path as the engine keys documents: '/' separators, no empty parts.</summary>
        public static string NormalizePath(string path) =>
            string.Join("/", path.Split(new[] { '/', '\\' }, StringSplitOptions.RemoveEmptyEntries));

        /// <summary>User line and book ids start here.</summary>
        public static long IdBase
        {
            get
            {
                NativeAbi.EnsureLoaded();
                return Native.Call(0, Mp.Op("user_id_base").End(), s => Native.One(s, "value", (ref MpReader r) => r.Long()));
            }
        }

        public void Dispose()
        {
            Index.Dispose();
            _handle.Dispose();
        }
    }

    /// <summary>User indexes searched as one: the first leads, the rest are attached to it.</summary>
    public sealed class UserSpaceIndexSet
    {
        public UserSpaceIndexSet(IReadOnlyList<UserSpaceIndex> indexes)
        {
            if (indexes == null) throw new ArgumentNullException(nameof(indexes));
            if (indexes.Count == 0) throw new ArgumentException("a set needs at least one user index", nameof(indexes));
            Indexes = indexes;
            var rest = new List<UserSpaceIndex>();
            for (int i = 1; i < indexes.Count; i++) rest.Add(indexes[i]);
            Index.AttachUserIndexes(rest);
        }
        public IReadOnlyList<UserSpaceIndex> Indexes { get; }
        public SeforimIndex Index => Indexes[0].Index;
        public IReadOnlyList<UserDocumentInfo> Documents() => Index.Documents();
        public IReadOnlyList<UserLineSource?> LineSources(IReadOnlyList<long> lineIds) => Index.LineSources(lineIds);
        public IReadOnlyList<string?> LineTexts(IReadOnlyList<long> lineIds) => Index.LineTexts(lineIds);
    }

    // ══ documents index (catalog, local files) ══════════════════════════════

    /// <summary>A documents query tree; every leaf names its field, a text value is ONE term.</summary>
    public sealed class DocQuery
    {
        private readonly Action<Mp> _write;
        private DocQuery(Action<Mp> write) { _write = write; }
        internal void Write(Mp w) => _write(w);

        public static DocQuery All() => new DocQuery(w => w.Map().Field("type", "all").End());
        public static DocQuery Term(string field, object value) =>
            new DocQuery(w => w.Map().Field("type", "term").Field("field", field).Key("value").Any(value).End());
        public static DocQuery Terms(string field, IEnumerable<object> values) => new DocQuery(w =>
        {
            w.Map().Field("type", "terms").Field("field", field).Key("values").Array();
            foreach (var v in values) w.Any(v);
            w.End().End();
        });
        public static DocQuery Terms(string field, IEnumerable<string> values) => Terms(field, Objects(values));
        public static DocQuery Prefix(string field, string value) =>
            new DocQuery(w => w.Map().Field("type", "prefix").Field("field", field).Field("value", value).End());
        public static DocQuery Wildcard(string field, string pattern) =>
            new DocQuery(w => w.Map().Field("type", "wildcard").Field("field", field).Field("pattern", pattern).End());
        public static DocQuery Regex(string field, string pattern) =>
            new DocQuery(w => w.Map().Field("type", "regex").Field("field", field).Field("pattern", pattern).End());
        /// <summary><paramref name="expansionRank"/>: "edits" (default) or "relative_similarity".</summary>
        public static DocQuery Fuzzy(string field, string value, int distance, bool transposition = false, bool prefix = false,
                                     int? maxExpansions = null, string? expansionRank = null) => new DocQuery(w =>
        {
            w.Map().Field("type", "fuzzy").Field("field", field).Field("value", value).Field("distance", distance)
                .Field("transposition", transposition).Field("prefix", prefix);
            if (maxExpansions.HasValue) w.Field("max_expansions", maxExpansions.Value);
            if (expansionRank != null) w.Field("expansion_rank", expansionRank);
            w.End();
        });
        /// <summary>An inclusive range; a null bound is open.</summary>
        public static DocQuery Range(string field, object? min, object? max) => new DocQuery(w =>
        {
            w.Map().Field("type", "range").Field("field", field);
            if (min != null) w.Key("min").Any(min);
            if (max != null) w.Key("max").Any(max);
            w.End();
        });
        public static DocQuery Bool(IEnumerable<DocQuery>? must = null, IEnumerable<DocQuery>? should = null, IEnumerable<DocQuery>? mustNot = null) =>
            new DocQuery(w =>
            {
                w.Map().Field("type", "bool");
                void List(string k, IEnumerable<DocQuery>? qs)
                {
                    if (qs == null) return;
                    w.Key(k).Array();
                    foreach (var q in qs) q.Write(w);
                    w.End();
                }
                List("must", must); List("should", should); List("must_not", mustNot);
                w.End();
            });
        public static DocQuery Const(DocQuery query, float score) =>
            new DocQuery(w => { w.Map().Field("type", "const").Key("query"); query.Write(w); w.Key("score").Double(score).End(); });
        public static DocQuery Boost(DocQuery query, float boost) =>
            new DocQuery(w => { w.Map().Field("type", "boost").Key("query"); query.Write(w); w.Key("boost").Double(boost).End(); });

        private static IEnumerable<object> Objects(IEnumerable<string> values) { foreach (var v in values) yield return v; }
    }

    /// <summary>What a documents search reads beside the matches.</summary>
    public sealed class MatchRequest
    {
        /// <summary>Fast fields read per match (columns in this order).</summary>
        public List<string> Fast { get; } = new List<string>();
        /// <summary>Terms whose positions are read per match.</summary>
        public List<(string Field, object Value)> Positions { get; } = new List<(string, object)>();
        /// <summary>Terms whose presence is read per match (bit sets).</summary>
        public List<(string Field, object Value)> Presence { get; } = new List<(string, object)>();
        /// <summary>Sub-queries whose match is read per match (bit sets).</summary>
        public List<DocQuery> Flags { get; } = new List<DocQuery>();
        public bool Scores { get; set; }

        internal void Write(Mp w)
        {
            w.Map().Key("fast").Strs(Fast);
            void Terms(string k, List<(string Field, object Value)> list)
            {
                w.Key(k).Array();
                foreach (var (f, v) in list) w.Map().Field("field", f).Key("value").Any(v).End();
                w.End();
            }
            Terms("positions", Positions);
            Terms("presence", Presence);
            w.Key("flags").Array();
            foreach (var q in Flags) q.Write(w);
            w.End().Field("scores", Scores).End();
        }
    }

    public sealed class DocumentsIndexInfo
    {
        public SchemaSpec Spec { get; internal set; } = new SchemaSpec();
        public long NumDocs { get; internal set; }
        public string? Payload { get; internal set; }
    }

    public sealed class DocumentNumbers
    {
        public uint[] Counts { get; set; } = System.Array.Empty<uint>();
        public ulong[] Values { get; set; } = System.Array.Empty<ulong>();
    }

    public sealed class DocumentPresence
    {
        public int WordsPerMatch { get; set; }
        public ulong[] Bits { get; set; } = System.Array.Empty<ulong>();
        public bool Holds(int match, int term) => (Bits[match * WordsPerMatch + (term >> 6)] >> (term & 63) & 1) != 0;
    }

    public sealed class DocumentPositions
    {
        public uint[] Counts { get; set; } = System.Array.Empty<uint>();
        public uint[] Values { get; set; } = System.Array.Empty<uint>();
    }

    /// <summary>A generic documents index over a host-declared schema.</summary>
    public sealed class DocumentsIndex : IDisposable
    {
        private readonly Handle _handle;
        private DocumentsIndex(Handle handle) { _handle = handle; }
        private ulong H => _handle.Value;

        public static DocumentsIndex Create(string directory, SchemaSpec schema)
        {
            if (schema == null) throw new ArgumentNullException(nameof(schema));
            var w = new Mp().Map().Field("kind", "documents").Field("create", true).Key("schema");
            schema.Write(w);
            return new DocumentsIndex(new Handle(Native.Open(directory, w.End())));
        }

        public static DocumentsIndex Open(string directory) =>
            new DocumentsIndex(new Handle(Native.Open(directory, new Mp().Map().Field("kind", "documents").End())));

        public DocumentsIndexInfo Info() => Native.Call(H, Mp.Op("info").End(), s =>
        {
            var r = new MpReader(s);
            var info = new DocumentsIndexInfo();
            for (int n = r.Map(); n > 0; n--)
                switch (r.Str())
                {
                    case "spec": info.Spec = SchemaSpec.Read(ref r); break;
                    case "num_docs": info.NumDocs = r.Long(); break;
                    case "payload": info.Payload = r.StrOrNil(); break;
                    default: r.Skip(); break;
                }
            return info;
        });

        public void Reload() => Native.Call(H, Mp.Op("reload").End());

        public unsafe DocumentsWriter OpenWriter(long heapBytes, int threads = 0)
        {
            var w = new Mp().Map();
            if (heapBytes > 0) w.Field("heap_bytes", heapBytes);
            if (threads > 0) w.Field("threads", threads);
            byte[] o = w.End().ToArray();
            ulong h;
            fixed (byte* p = o) Native.Check(Native.se_writer_new(H, p, (UIntPtr)o.Length, &h));
            return new DocumentsWriter(new Handle(h));
        }

        public DocumentMatches Search(DocQuery query, MatchRequest? request = null, CancellationToken ct = default)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            ct.ThrowIfCancellationRequested();
            using var cancel = new NativeCancel(ct);
            var w = Mp.Op("search").Key("query");
            query.Write(w);
            if (request != null) { w.Key("request"); request.Write(w); }
            w.Key("cancel").ULong(cancel.Value).End();
            var (h, count) = Native.Call(H, w, s =>
            {
                var r = new MpReader(s);
                ulong handle = 0; long c = 0;
                for (int n = r.Map(); n > 0; n--)
                    switch (r.Str())
                    {
                        case "handle": handle = r.ULong(); break;
                        case "count": c = r.Long(); break;
                        default: r.Skip(); break;
                    }
                return (handle, c);
            });
            return new DocumentMatches(new Handle(h), checked((int)count));
        }

        /// <summary>Terms of a field from a prefix, with their document counts (0 = no limit).</summary>
        public KeyValuePair<string, long>[] Terms(string field, string prefix = "", long limit = 0) =>
            Native.Call(H, Mp.Op("terms").Field("field", field).Field("prefix", prefix ?? "").Field("limit", limit).End(), s =>
            {
                var r = new MpReader(s);
                var a = new KeyValuePair<string, long>[r.Array()];
                for (int i = 0; i < a.Length; i++) { r.Array(); string t = r.Str(); a[i] = new KeyValuePair<string, long>(t, r.Long()); }
                return a;
            });

        public void Dispose() => _handle.Dispose();
    }

    /// <summary>Feeds a documents index (binary batches).</summary>
    public sealed unsafe class DocumentsWriter : IDisposable
    {
        private readonly Handle _handle;
        internal DocumentsWriter(Handle handle) { _handle = handle; }

        public long Add(DocumentBatch batch)
        {
            if (batch == null) throw new ArgumentNullException(nameof(batch));
            byte[] b = batch.ToBytes();
            fixed (byte* p = b) Native.Check(Native.se_writer_feed(_handle.Value, 4, p, (UIntPtr)b.Length));
            return batch.Count;
        }

        public void Delete(DocQuery query)
        {
            var w = Mp.Op("delete").Key("query");
            query.Write(w);
            Native.WriterOp(_handle.Value, w.End(), _ => 0);
        }

        public void Commit(string? payload = null)
        {
            var w = new Mp().Map();
            if (payload != null) w.Field("payload", payload);
            byte[] o = w.End().ToArray();
            Native.Bytes b;
            fixed (byte* p = o) Native.Check(Native.se_writer_save(_handle.Value, 0, p, (UIntPtr)o.Length, 0, &b));
            Native.Free(b);
        }

        /// <summary>Drops the work since the last commit; the writer stays open.</summary>
        public void Rollback() => Native.WriterOp(_handle.Value, Mp.Op("rollback").End(), _ => 0);

        /// <summary>Merges the index into one segment.</summary>
        public void Merge() => Native.WriterOp(_handle.Value, Mp.Op("merge").End(), _ => 0);

        public void Dispose() => _handle.Dispose();
    }

    /// <summary>A documents search's matches and the columns read for them (binary).</summary>
    public sealed class DocumentMatches : IDisposable
    {
        private readonly Handle _handle;
        internal DocumentMatches(Handle handle, int count) { _handle = handle; Count = count; }
        public int Count { get; }

        private T Op<T>(Mp req, Native.Reader<T> read) => Native.Call(_handle.Value, req, read);

        public ulong[] Addresses() => Op(Mp.Op("addresses").End(), s => Native.U64s(s).ToArray());

        /// <summary>Per-match scores (empty without <see cref="MatchRequest.Scores"/>).</summary>
        public float[] Scores() => Op(Mp.Op("scores").End(), s =>
        {
            var a = new float[s.Length / 4];
            for (int i = 0; i < a.Length; i++) a[i] = BitConverter.ToSingle(BitConverter.GetBytes(BinaryPrimitives.ReadInt32LittleEndian(s.Slice(4 * i))), 0);
            return a;
        });

        public DocumentNumbers Numbers(int column)
        {
            int count = Count;
            return Op(Mp.Op("numbers").Field("column", column).End(), s =>
                new DocumentNumbers { Counts = Native.U32s(s.Slice(0, 4 * count)), Values = Native.U64s(s.Slice(4 * count)).ToArray() });
        }

        private T Blobs<T>(int column, Func<uint[], uint[], byte[], T> make)
        {
            int count = Count;
            return Op(Mp.Op("blobs").Field("column", column).End(), s =>
            {
                var counts = Native.U32s(s.Slice(0, 4 * count));
                long values = 0;
                foreach (uint c in counts) values += c;
                var lengths = Native.U32s(s.Slice(4 * count, checked((int)(4 * values))));
                var data = s.Slice(4 * count + (int)(4 * values)).ToArray();
                return make(counts, lengths, data);
            });
        }

        public string[][] Strings(int column) => Blobs(column, (counts, lengths, data) =>
        {
            var result = new string[counts.Length][];
            int value = 0, offset = 0;
            for (int i = 0; i < counts.Length; i++)
            {
                var row = new string[counts[i]];
                for (int k = 0; k < row.Length; k++)
                {
                    int len = (int)lengths[value++];
                    row[k] = Encoding.UTF8.GetString(data, offset, len);
                    offset += len;
                }
                result[i] = row;
            }
            return result;
        });

        public byte[][][] Bytes(int column) => Blobs(column, (counts, lengths, data) =>
        {
            var result = new byte[counts.Length][][];
            int value = 0, offset = 0;
            for (int i = 0; i < counts.Length; i++)
            {
                var row = new byte[counts[i]][];
                for (int k = 0; k < row.Length; k++)
                {
                    int len = (int)lengths[value++];
                    row[k] = new byte[len];
                    Buffer.BlockCopy(data, offset, row[k], 0, len);
                    offset += len;
                }
                result[i] = row;
            }
            return result;
        });

        public DocumentPositions Positions(int term)
        {
            int count = Count;
            return Op(Mp.Op("positions").Field("term", term).End(), s =>
                new DocumentPositions { Counts = Native.U32s(s.Slice(0, 4 * count)), Values = Native.U32s(s.Slice(4 * count)) });
        }

        public DocumentPresence Presence() => Bits("presence");
        public DocumentPresence Flags() => Bits("flags");

        private DocumentPresence Bits(string op) => Op(Mp.Op(op).End(), s => new DocumentPresence
        {
            WordsPerMatch = (int)BinaryPrimitives.ReadUInt32LittleEndian(s),
            Bits = Native.U64s(s.Slice(4)).ToArray(),
        });

        /// <summary>A match's stored document (decoded once: field name -> values).</summary>
        public IReadOnlyDictionary<string, object?> Document(ulong address) =>
            Op(Mp.Op("document").Key("address").ULong(address).End(), s =>
                new MpReader(s).Value() as IReadOnlyDictionary<string, object?> ?? new Dictionary<string, object?>());

        public void Dispose() => _handle.Dispose();
    }

    /// <summary>Documents for <see cref="DocumentsWriter.Add"/> in the engine's binary batch:
    /// strings and field names once, varint numbers.</summary>
    public sealed class DocumentBatch
    {
        private const byte KindU64 = 0, KindI64 = 1, KindF64 = 2, KindString = 3, KindTokens = 4;
        private readonly Dictionary<string, int> _stringIds = new Dictionary<string, int>(StringComparer.Ordinal);
        private readonly Dictionary<string, int> _fieldIds = new Dictionary<string, int>(StringComparer.Ordinal);
        private readonly ByteBuffer _strings = new ByteBuffer(), _fields = new ByteBuffer(), _docs = new ByteBuffer(), _doc = new ByteBuffer();
        private int _docValues;
        private bool _inDocument;

        public int Count { get; private set; }

        public void BeginDocument() { EndDocument(); _inDocument = true; Count++; }
        public void AddU64(string field, ulong value) { Value(field, KindU64); _doc.Varint(value); }
        public void AddI64(string field, long value) { Value(field, KindI64); _doc.Varint((ulong)((value << 1) ^ (value >> 63))); }
        public void AddF64(string field, double value) { Value(field, KindF64); _doc.Bytes(BitConverter.GetBytes(value)); }

        public void AddString(string field, string value)
        {
            if (value == null) throw new ArgumentNullException(nameof(value));
            Value(field, KindString);
            _doc.Varint((ulong)StringId(value));
        }

        /// <summary>A text field given as the host's own tokens.</summary>
        public void AddTokens(string field, string text, IEnumerable<string> tokens)
        {
            if (text == null) throw new ArgumentNullException(nameof(text));
            Value(field, KindTokens);
            _doc.Varint((ulong)StringId(text));
            var ids = new List<int>();
            foreach (var t in tokens) ids.Add(StringId(t ?? throw new ArgumentException("a token is null", nameof(tokens))));
            _doc.Varint((ulong)ids.Count);
            foreach (int id in ids) _doc.Varint((ulong)id);
        }

        public void Clear()
        {
            _stringIds.Clear(); _fieldIds.Clear(); _strings.Clear(); _fields.Clear(); _docs.Clear(); _doc.Clear();
            _docValues = 0; _inDocument = false; Count = 0;
        }

        internal byte[] ToBytes()
        {
            EndDocument();
            var all = new ByteBuffer();
            all.Bytes(new[] { (byte)'S', (byte)'D', (byte)'B', (byte)'1' });
            all.Varint((ulong)_stringIds.Count); all.Append(_strings);
            all.Varint((ulong)_fieldIds.Count); all.Append(_fields);
            all.Varint((ulong)Count); all.Append(_docs);
            return all.ToArray();
        }

        private void EndDocument()
        {
            if (!_inDocument) return;
            _docs.Varint((ulong)_docValues);
            _docs.Append(_doc);
            _doc.Clear();
            _docValues = 0;
            _inDocument = false;
        }

        private void Value(string field, byte kind)
        {
            if (field == null) throw new ArgumentNullException(nameof(field));
            if (!_inDocument) throw new InvalidOperationException("call BeginDocument before adding values");
            if (!_fieldIds.TryGetValue(field, out int fieldId))
            {
                fieldId = _fieldIds.Count;
                _fieldIds.Add(field, fieldId);
                _fields.Varint((ulong)StringId(field));
            }
            _doc.Varint((ulong)fieldId);
            _doc.Byte(kind);
            _docValues++;
        }

        private int StringId(string s)
        {
            if (_stringIds.TryGetValue(s, out int id)) return id;
            id = _stringIds.Count;
            _stringIds.Add(s, id);
            byte[] utf8 = Encoding.UTF8.GetBytes(s);
            _strings.Varint((ulong)utf8.Length);
            _strings.Bytes(utf8);
            return id;
        }

        private sealed class ByteBuffer
        {
            private byte[] _buf = new byte[256];
            private int _len;
            public void Clear() => _len = 0;
            public void Byte(byte b) { Ensure(1); _buf[_len++] = b; }
            public void Varint(ulong v)
            {
                Ensure(10);
                while (v >= 0x80) { _buf[_len++] = (byte)(v | 0x80); v >>= 7; }
                _buf[_len++] = (byte)v;
            }
            public void Bytes(byte[] bytes) { Ensure(bytes.Length); Buffer.BlockCopy(bytes, 0, _buf, _len, bytes.Length); _len += bytes.Length; }
            public void Append(ByteBuffer o) { Ensure(o._len); Buffer.BlockCopy(o._buf, 0, _buf, _len, o._len); _len += o._len; }
            public byte[] ToArray() { var r = new byte[_len]; Buffer.BlockCopy(_buf, 0, r, 0, _len); return r; }
            private void Ensure(int more) { if (_len + more > _buf.Length) System.Array.Resize(ref _buf, Math.Max(_buf.Length * 2, _len + more)); }
        }
    }

    // ══ semantic: Otzaria's vector rows, Lucene KNN, the query model ════════

    public sealed class VectorRowNote
    {
        public long LineIndex { get; set; }
        public long CharPos { get; set; } = -1;
        public bool HasMarker { get; set; }
        public string Body { get; set; } = "";
    }

    /// <summary>A host row of seforim.db AS STORED (raw content bytes) with its notes.</summary>
    public sealed class VectorRow
    {
        public long LineId { get; set; }
        public byte[] Content { get; set; } = System.Array.Empty<byte>();
        public IList<VectorRowNote> Notes { get; set; } = System.Array.Empty<VectorRowNote>();

        internal static void WriteRows(Mp w, IList<VectorRow> rows)
        {
            w.Map().Key("rows").Array();
            foreach (var r in rows) w.Map().Field("line_id", r.LineId).Key("content").Bin(r.Content).End();
            w.End().Key("notes");
            WriteNotes(w, rows);
            w.End();
        }

        internal static void WriteNotes(Mp w, IList<VectorRow> rows)
        {
            w.Array();
            for (int i = 0; i < rows.Count; i++)
                foreach (var n in rows[i].Notes)
                    w.Map().Field("row", i).Field("line_index", n.LineIndex).Field("char_pos", n.CharPos)
                        .Field("has_marker", n.HasMarker).Field("body", n.Body ?? "").End();
            w.End();
        }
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
        /// <summary>Lines whose host rows the search needs: give them (AddVectorRows), search again.</summary>
        public List<long> NeedRows { get; } = new List<long>();
        public long Vectors { get; set; }
        public long Unmapped { get; set; }
    }

    public sealed class OtzariaSemanticOptions
    {
        public int K { get; set; } = 10;
        public ICollection<long>? Books { get; set; }
        public int Threads { get; set; }
    }

    public sealed class KnnHit
    {
        public long Id { get; set; }
        public long Group { get; set; }
        public float Score { get; set; }
        public int Field { get; set; }
    }

    public sealed class KnnResult
    {
        public List<KnnHit> Hits { get; set; } = new List<KnnHit>();
        public bool Short { get; set; }
    }

    public sealed class KnnOptions
    {
        public int K { get; set; } = 150;
        public IReadOnlyList<int>? Fields { get; set; }
        public IReadOnlyCollection<long>? Groups { get; set; }
        public int ExactLimit { get; set; } = 100_000;
        public int ExactShare { get; set; } = 8;
    }

    /// <summary>A Lucene byte-vector index searched as Lucene does (Pardes's pack).</summary>
    public sealed class VectorKnnIndex : IDisposable
    {
        private readonly Handle _handle;
        private VectorKnnIndex(Handle h) { _handle = h; }

        public static VectorKnnIndex Open(string directory, IReadOnlyList<string> vectorFields, string idField, string groupField) =>
            new VectorKnnIndex(new Handle(Native.SemOpen("knn", directory, new Mp().Map().Key("vector_fields").Strs(vectorFields)
                .Field("id_field", idField).Field("group_field", groupField).End())));

        /// <summary>The index's info (decoded once: vectors, user_data, ...).</summary>
        public IReadOnlyDictionary<string, object?> Info() =>
            Native.SemCall(_handle.Value, Mp.Op("info").End(), 0, s =>
                new MpReader(s).Value() as IReadOnlyDictionary<string, object?> ?? new Dictionary<string, object?>());

        public KnnResult Search(float[] query, KnnOptions? options = null, CancellationToken ct = default)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            options ??= new KnnOptions();
            var w = Mp.Op("knn").Key("args").Map().Key("query").Floats(query).Field("k", options.K)
                .Field("exact_limit", options.ExactLimit).Field("exact_share", options.ExactShare);
            if (options.Fields != null && options.Fields.Count > 0) { w.Key("fields").Array(); foreach (int f in options.Fields) w.Long(f); w.End(); }
            if (options.Groups != null) w.Key("groups").Longs(options.Groups);
            w.End().End();
            using var cancel = new NativeCancel(ct);
            return Native.SemCall(_handle.Value, w, cancel.Value, s =>
            {
                var r = new MpReader(s);
                var res = new KnnResult();
                for (int n = r.Map(); n > 0; n--)
                    switch (r.Str())
                    {
                        case "short": res.Short = r.Bool(); break;
                        case "hits":
                            for (int k = r.Array(); k > 0; k--)
                            {
                                var h = new KnnHit();
                                for (int m = r.Map(); m > 0; m--)
                                    switch (r.Str())
                                    {
                                        case "id": h.Id = r.Long(); break;
                                        case "group": h.Group = r.Long(); break;
                                        case "score": h.Score = (float)r.Double(); break;
                                        case "field": h.Field = (int)r.Long(); break;
                                        default: r.Skip(); break;
                                    }
                                res.Hits.Add(h);
                            }
                            break;
                        default: r.Skip(); break;
                    }
                return res;
            });
        }

        /// <summary>Reads the vectors into the page cache; returns the bytes read.</summary>
        public long Prefetch(CancellationToken ct = default)
        {
            using var cancel = new NativeCancel(ct);
            return Native.SemCall(_handle.Value, Mp.Op("prefetch").End(), cancel.Value, s => Native.One(s, "count", (ref MpReader r) => r.Long()));
        }

        public void Dispose() => _handle.Dispose();
    }

    /// <summary>A semantic query model (ONNX): embeds the user's query.</summary>
    public sealed unsafe class QueryModel : IDisposable
    {
        private readonly Handle _handle;

        private QueryModel(Handle h)
        {
            _handle = h;
            try { Dimension = (int)Native.SemCall(h.Value, Mp.Op("dims").End(), 0, s => Native.One(s, "dims", (ref MpReader r) => r.Long())); }
            catch { h.Dispose(); throw; }
        }

        /// <summary>Loads the ONNX runtime library (once per process).</summary>
        public static void InitRuntime(string onnxRuntimePath)
        {
            NativeAbi.EnsureLoaded();
            Native.SemCall(0, Mp.Op("query_runtime_init").Key("args").Map().Field("path", onnxRuntimePath).End().End(), 0, _ => 0);
        }

        public static QueryModel Open(string directory, string? graph = null)
        {
            var o = new Mp().Map();
            if (!string.IsNullOrEmpty(graph)) o.Field("graph", graph!);
            return new QueryModel(new Handle(Native.SemOpen("query_model", directory, o.End())));
        }

        public int Dimension { get; }

        public float[] Embed(string query)
        {
            if (query == null) throw new ArgumentNullException(nameof(query));
            byte[] texts = new Mp().Array().Str(query).End().ToArray();
            Native.Bytes b;
            fixed (byte* p = texts) Native.Check(Native.se_sem_embed(_handle.Value, p, (UIntPtr)texts.Length, 0, &b));
            return Native.Take(b, s =>
            {
                int count = (int)BinaryPrimitives.ReadUInt32LittleEndian(s);
                int dims = (int)BinaryPrimitives.ReadUInt32LittleEndian(s.Slice(4));
                var v = new float[count > 0 ? dims : 0];
                for (int i = 0; i < v.Length; i++)
                {
                    uint u = BinaryPrimitives.ReadUInt32LittleEndian(s.Slice(8 + 4 * i));
                    v[i] = *(float*)&u;
                }
                return v;
            });
        }

        public void Dispose() => _handle.Dispose();
    }
}
