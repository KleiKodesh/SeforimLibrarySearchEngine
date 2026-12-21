using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// The engine's wire format for structured data (ABI 39): JSON text (the default) or,
    /// after <see cref="NativeAbi.UseMessagePack"/>, MessagePack. Requests are written once
    /// through <see cref="WireWriter"/> straight into the chosen format, and results are read
    /// straight from it into the same value model (string / double / long / bool / null /
    /// List / Dictionary): with MessagePack on, no JSON text is built or parsed anywhere.
    /// Dependency-free and reflection-free (AOT / trim safe).
    /// </summary>
    internal static class Wire
    {
        private static volatile bool _messagePack;

        /// <summary>True after <see cref="NativeAbi.UseMessagePack"/>.</summary>
        public static bool MessagePack => _messagePack;

        internal static void SetMessagePack() => _messagePack = true;

        /// <summary>Reads and frees a structured result (null pointer = the last native error).
        /// <paramref name="exactIntegers"/>: as <see cref="Json.Parse(string, bool)"/>.</summary>
        public static unsafe object? Take(IntPtr p, bool exactIntegers = false)
        {
            if (!_messagePack) return Json.Parse(Interop.TakeString(p), exactIntegers);
            if (p == IntPtr.Zero) throw Interop.Fail(Interop.LastError());
            try
            {
                byte* b = (byte*)p;
                ulong n = 0;
                for (int i = 7; i >= 0; i--) n = (n << 8) | b[i];
                var reader = new MsgPackReader(b + 8, checked((int)n), exactIntegers);
                object? value = reader.ReadValue();
                if (!reader.AtEnd) throw new FormatException("trailing MessagePack");
                return value;
            }
            finally { NativeMethods.se_msgpack_free(p); }
        }

        private unsafe struct MsgPackReader
        {
            private readonly byte* _p;
            private readonly int _len;
            private readonly bool _exact;
            private int _i;

            public MsgPackReader(byte* p, int len, bool exact) { _p = p; _len = len; _exact = exact; _i = 0; }

            public bool AtEnd => _i == _len;

            private byte Byte()
            {
                if (_i >= _len) throw new FormatException("unexpected end of MessagePack");
                return _p[_i++];
            }

            private ulong Big(int bytes)
            {
                ulong v = 0;
                for (int k = 0; k < bytes; k++) v = (v << 8) | Byte();
                return v;
            }

            private object Integer(long v) =>
                _exact && (v >= (1L << 53) || v <= -(1L << 53)) ? (object)v : (double)v;

            private object Unsigned(ulong v) =>
                v > long.MaxValue ? (_exact ? (object)v : (double)v) : Integer((long)v);

            private string Str(int n)
            {
                if (n < 0 || _i + n > _len) throw new FormatException("MessagePack string past the end");
                string s = Encoding.UTF8.GetString(_p + _i, n);
                _i += n;
                return s;
            }

            public object? ReadValue()
            {
                byte t = Byte();
                if (t <= 0x7f) return Integer(t);
                if (t >= 0xe0) return Integer((sbyte)t);
                if ((t & 0xf0) == 0x80) return Map(t & 0x0f);
                if ((t & 0xf0) == 0x90) return Array(t & 0x0f);
                if ((t & 0xe0) == 0xa0) return Str(t & 0x1f);
                switch (t)
                {
                    case 0xc0: return null;
                    case 0xc2: return false;
                    case 0xc3: return true;
                    case 0xca: { uint u = (uint)Big(4); float f = BitConverterSingle(u); return double.Parse(f.ToString("R", CultureInfo.InvariantCulture), CultureInfo.InvariantCulture); } // as JSON: the shortest decimal
                    case 0xcb: return BitConverter.Int64BitsToDouble((long)Big(8));
                    case 0xcc: return Integer((long)Big(1));
                    case 0xcd: return Integer((long)Big(2));
                    case 0xce: return Integer((long)Big(4));
                    case 0xcf: return Unsigned(Big(8));
                    case 0xd0: return Integer((sbyte)Big(1));
                    case 0xd1: return Integer((short)Big(2));
                    case 0xd2: return Integer((int)Big(4));
                    case 0xd3: return Integer((long)Big(8));
                    case 0xd9: return Str((int)Big(1));
                    case 0xda: return Str((int)Big(2));
                    case 0xdb: return Str(checked((int)Big(4)));
                    case 0xdc: return Array((int)Big(2));
                    case 0xdd: return Array(checked((int)Big(4)));
                    case 0xde: return Map((int)Big(2));
                    case 0xdf: return Map(checked((int)Big(4)));
                    default: throw new FormatException("unsupported MessagePack type 0x" + t.ToString("x2", CultureInfo.InvariantCulture));
                }
            }

            private static unsafe float BitConverterSingle(uint u) => *(float*)&u;

            private List<object?> Array(int n)
            {
                var list = new List<object?>(Math.Min(n, 1 << 16));
                for (int k = 0; k < n; k++) list.Add(ReadValue());
                return list;
            }

            private Dictionary<string, object?> Map(int n)
            {
                var obj = new Dictionary<string, object?>(StringComparer.Ordinal);
                for (int k = 0; k < n; k++)
                {
                    object? key = ReadValue();
                    string name = key as string
                        ?? (key is double d ? d.ToString("R", CultureInfo.InvariantCulture)
                        : key is long l ? l.ToString(CultureInfo.InvariantCulture)
                        : throw new FormatException("MessagePack map key is not a string or integer"));
                    obj[name] = ReadValue();
                }
                return obj;
            }
        }
    }

    /// <summary>
    /// Writes one request in the wire format: JSON text, or MessagePack (maps and arrays get a
    /// 32-bit header patched with their count on close). The same calls produce both.
    /// </summary>
    internal sealed class WireWriter
    {
        private readonly bool _mp;
        private readonly StringBuilder? _sb;
        private readonly List<byte>? _buf;
        private readonly Stack<Frame> _frames = new Stack<Frame>();

        private struct Frame
        {
            public bool IsObject;
            public int Count;
            public int Header;
            public bool AfterName;
        }

        public WireWriter() : this(Wire.MessagePack) { }

        public WireWriter(bool messagePack)
        {
            _mp = messagePack;
            if (_mp) _buf = new List<byte>(256);
            else _sb = new StringBuilder(256);
        }

        /// <summary>The request bytes: UTF-8 JSON or MessagePack.</summary>
        public byte[] ToBytes()
        {
            if (_frames.Count != 0) throw new InvalidOperationException("unclosed request");
            return _mp ? _buf!.ToArray() : new UTF8Encoding(false).GetBytes(_sb!.ToString());
        }

        private void BeforeValue()
        {
            if (_frames.Count == 0) return;
            var f = _frames.Pop();
            if (f.IsObject)
            {
                if (!f.AfterName) throw new InvalidOperationException("value without a name");
                f.AfterName = false;
            }
            else
            {
                if (!_mp && f.Count > 0) _sb!.Append(',');
                f.Count++;
            }
            _frames.Push(f);
        }

        private void BeforeName()
        {
            var f = _frames.Pop();
            if (!f.IsObject || f.AfterName) throw new InvalidOperationException("name outside an object");
            if (!_mp && f.Count > 0) _sb!.Append(',');
            f.Count++;
            f.AfterName = true;
            _frames.Push(f);
        }

        public WireWriter BeginObject() => Begin(true);
        public WireWriter BeginArray() => Begin(false);

        private WireWriter Begin(bool isObject)
        {
            BeforeValue();
            int header = 0;
            if (_mp)
            {
                header = _buf!.Count;
                _buf.Add(isObject ? (byte)0xdf : (byte)0xdd);
                _buf.Add(0); _buf.Add(0); _buf.Add(0); _buf.Add(0);
            }
            else _sb!.Append(isObject ? '{' : '[');
            _frames.Push(new Frame { IsObject = isObject, Header = header });
            return this;
        }

        public WireWriter End()
        {
            var f = _frames.Pop();
            if (f.AfterName) throw new InvalidOperationException("name without a value");
            if (_mp)
            {
                _buf![f.Header + 1] = (byte)(f.Count >> 24);
                _buf[f.Header + 2] = (byte)(f.Count >> 16);
                _buf[f.Header + 3] = (byte)(f.Count >> 8);
                _buf[f.Header + 4] = (byte)f.Count;
            }
            else _sb!.Append(f.IsObject ? '}' : ']');
            return this;
        }

        /// <summary>A field name in an object.</summary>
        public WireWriter Name(string name)
        {
            BeforeName();
            if (_mp) WriteStr(name);
            else { Json.WriteString(_sb!, name); _sb!.Append(':'); }
            return this;
        }

        /// <summary>An integer map key (JSON: its decimal text, as serde reads integer keys).</summary>
        public WireWriter IntName(long key)
        {
            BeforeName();
            if (_mp) WriteInt(key);
            else _sb!.Append('"').Append(key.ToString(CultureInfo.InvariantCulture)).Append("\":");
            return this;
        }

        public WireWriter String(string value)
        {
            BeforeValue();
            if (_mp) WriteStr(value);
            else Json.WriteString(_sb!, value);
            return this;
        }

        public WireWriter Long(long value)
        {
            BeforeValue();
            if (_mp) WriteInt(value);
            else _sb!.Append(value.ToString(CultureInfo.InvariantCulture));
            return this;
        }

        /// <summary>An unsigned integer over the whole u64 range.</summary>
        public WireWriter ULong(ulong value)
        {
            if (value <= long.MaxValue) return Long((long)value);
            BeforeValue();
            if (_mp) { _buf!.Add(0xcf); Big(value, 8); }
            else _sb!.Append(value.ToString(CultureInfo.InvariantCulture));
            return this;
        }

        /// <summary>A finite floating-point number.</summary>
        public WireWriter Double(double value)
        {
            if (double.IsNaN(value) || double.IsInfinity(value)) throw new ArgumentException("not a finite number", nameof(value));
            BeforeValue();
            if (_mp) { _buf!.Add(0xcb); Big((ulong)BitConverter.DoubleToInt64Bits(value), 8); }
            else
            {
                string s = value.ToString("R", CultureInfo.InvariantCulture);
                _sb!.Append(s);
                if (s.IndexOfAny(new[] { '.', 'E', 'e' }) < 0) _sb.Append(".0");
            }
            return this;
        }

        public WireWriter Bool(bool value)
        {
            BeforeValue();
            if (_mp) _buf!.Add(value ? (byte)0xc3 : (byte)0xc2);
            else _sb!.Append(value ? "true" : "false");
            return this;
        }

        public WireWriter Null()
        {
            BeforeValue();
            if (_mp) _buf!.Add(0xc0);
            else _sb!.Append("null");
            return this;
        }

        public WireWriter Field(string name, string value) => Name(name).String(value);
        public WireWriter Field(string name, long value) => Name(name).Long(value);
        public WireWriter Field(string name, bool value) => Name(name).Bool(value);

        private void Big(ulong v, int bytes)
        {
            for (int k = bytes - 1; k >= 0; k--) _buf!.Add((byte)(v >> (8 * k)));
        }

        private void WriteInt(long v)
        {
            if (v >= 0)
            {
                if (v <= 0x7f) _buf!.Add((byte)v);
                else if (v <= 0xff) { _buf!.Add(0xcc); Big((ulong)v, 1); }
                else if (v <= 0xffff) { _buf!.Add(0xcd); Big((ulong)v, 2); }
                else if (v <= 0xffffffffL) { _buf!.Add(0xce); Big((ulong)v, 4); }
                else { _buf!.Add(0xcf); Big((ulong)v, 8); }
            }
            else if (v >= -32) _buf!.Add((byte)(sbyte)v);
            else if (v >= sbyte.MinValue) { _buf!.Add(0xd0); Big((ulong)v, 1); }
            else if (v >= short.MinValue) { _buf!.Add(0xd1); Big((ulong)v, 2); }
            else if (v >= int.MinValue) { _buf!.Add(0xd2); Big((ulong)v, 4); }
            else { _buf!.Add(0xd3); Big((ulong)v, 8); }
        }

        private void WriteStr(string s)
        {
            byte[] b = Encoding.UTF8.GetBytes(s);
            int n = b.Length;
            if (n <= 31) _buf!.Add((byte)(0xa0 | n));
            else if (n <= 0xff) { _buf!.Add(0xd9); Big((ulong)n, 1); }
            else if (n <= 0xffff) { _buf!.Add(0xda); Big((ulong)n, 2); }
            else { _buf!.Add(0xdb); Big((ulong)n, 4); }
            _buf!.AddRange(b);
        }
    }
}
