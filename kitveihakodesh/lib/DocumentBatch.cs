using System;
using System.Collections.Generic;
using System.Text;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// Documents to add, written compactly: each distinct string (field names, stored texts,
    /// tokens) is sent once per batch and documents refer to it by number, numbers are varints.
    /// Indexed exactly as the same documents given to <see cref="DocumentsWriter.Add(string)"/>.
    /// Fill it document by document (<see cref="BeginDocument"/> then the field values), hand it
    /// to <see cref="DocumentsWriter.Add(DocumentBatch)"/>, then <see cref="Clear"/> to reuse it.
    /// Layout: seforim-engine <c>index/documents.rs</c> (module batch).
    /// </summary>
    public sealed class DocumentBatch
    {
        private const byte KindU64 = 0, KindI64 = 1, KindF64 = 2, KindString = 3, KindTokens = 4;

        private readonly Dictionary<string, int> _stringIds = new Dictionary<string, int>(StringComparer.Ordinal);
        private readonly Dictionary<string, int> _fieldIds = new Dictionary<string, int>(StringComparer.Ordinal);
        private readonly ByteBuffer _strings = new ByteBuffer();
        private readonly ByteBuffer _fields = new ByteBuffer();
        private readonly ByteBuffer _docs = new ByteBuffer();
        private readonly ByteBuffer _doc = new ByteBuffer();
        private int _docValues;
        private bool _inDocument;

        /// <summary>Documents in the batch.</summary>
        public int Count { get; private set; }

        /// <summary>Starts the next document; the values added after it belong to it.</summary>
        public void BeginDocument()
        {
            EndDocument();
            _inDocument = true;
            Count++;
        }

        public void AddU64(string field, ulong value)
        {
            Value(field, KindU64);
            _doc.Varint(value);
        }

        public void AddI64(string field, long value)
        {
            Value(field, KindI64);
            _doc.Varint((ulong)((value << 1) ^ (value >> 63)));
        }

        public void AddF64(string field, double value)
        {
            Value(field, KindF64);
            _doc.Bytes(BitConverter.GetBytes(value)); // little-endian on every supported platform
        }

        /// <summary>A plain string (a text field's tokenizer splits it).</summary>
        public void AddString(string field, string value)
        {
            if (value == null) throw new ArgumentNullException(nameof(value));
            Value(field, KindString);
            _doc.Varint((ulong)StringId(value));
        }

        /// <summary>Host tokens: the stored text and its words in order (position = index).</summary>
        public void AddTokens(string field, string text, IEnumerable<string> tokens)
        {
            if (text == null) throw new ArgumentNullException(nameof(text));
            if (tokens == null) throw new ArgumentNullException(nameof(tokens));
            Value(field, KindTokens);
            _doc.Varint((ulong)StringId(text));
            var ids = new List<int>();
            foreach (var t in tokens) ids.Add(StringId(t ?? throw new ArgumentException("a token is null", nameof(tokens))));
            _doc.Varint((ulong)ids.Count);
            foreach (int id in ids) _doc.Varint((ulong)id);
        }

        /// <summary>Empties the batch for reuse.</summary>
        public void Clear()
        {
            _stringIds.Clear();
            _fieldIds.Clear();
            _strings.Clear();
            _fields.Clear();
            _docs.Clear();
            _doc.Clear();
            _docValues = 0;
            _inDocument = false;
            Count = 0;
        }

        internal byte[] ToBytes()
        {
            EndDocument();
            var all = new ByteBuffer();
            all.Bytes(new[] { (byte)'S', (byte)'D', (byte)'B', (byte)'1' });
            all.Varint((ulong)_stringIds.Count);
            all.Append(_strings);
            all.Varint((ulong)_fieldIds.Count);
            all.Append(_fields);
            all.Varint((ulong)Count);
            all.Append(_docs);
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

        /// <summary>A growable byte array.</summary>
        private sealed class ByteBuffer
        {
            private byte[] _buf = new byte[256];
            private int _len;

            public void Clear() => _len = 0;

            public void Byte(byte b)
            {
                Ensure(1);
                _buf[_len++] = b;
            }

            public void Varint(ulong v)
            {
                Ensure(10);
                while (v >= 0x80)
                {
                    _buf[_len++] = (byte)(v | 0x80);
                    v >>= 7;
                }
                _buf[_len++] = (byte)v;
            }

            public void Bytes(byte[] bytes)
            {
                Ensure(bytes.Length);
                Buffer.BlockCopy(bytes, 0, _buf, _len, bytes.Length);
                _len += bytes.Length;
            }

            public void Append(ByteBuffer other)
            {
                Ensure(other._len);
                Buffer.BlockCopy(other._buf, 0, _buf, _len, other._len);
                _len += other._len;
            }

            public byte[] ToArray()
            {
                var result = new byte[_len];
                Buffer.BlockCopy(_buf, 0, result, 0, _len);
                return result;
            }

            private void Ensure(int more)
            {
                if (_len + more <= _buf.Length) return;
                int size = Math.Max(_buf.Length * 2, _len + more);
                Array.Resize(ref _buf, size);
            }
        }
    }
}
