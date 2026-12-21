using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;

namespace KitveiHakodesh.Search
{
    /// <summary>
    /// Just enough JSON for the engine's small control messages (requests,
    /// index info, term lists), with no package dependency, so the library
    /// stays identical on .NET and .NET Framework.
    /// </summary>
    internal static class Json
    {
        /// <summary>A parsed number as a long (a double, or a long from an exact parse).</summary>
        public static long ToLong(object? number) => number is long l ? l : (long)(double)number!;

        public static void WriteString(StringBuilder sb, string value)
        {
            sb.Append('"');
            foreach (char c in value)
            {
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (c < 0x20) sb.Append("\\u").Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                        else sb.Append(c);
                        break;
                }
            }
            sb.Append('"');
        }

        /// <summary>Parses a JSON value into string / double / bool / null /
        /// List&lt;object?&gt; / Dictionary&lt;string, object?&gt;.</summary>
        public static object? Parse(string json) => Parse(json, false);

        /// <summary>As <see cref="Parse(string)"/>; with <paramref name="exactIntegers"/> an integer too
        /// large for a double to hold exactly (2^53 and up: user line / book ids) comes back as a long.</summary>
        public static object? Parse(string json, bool exactIntegers)
        {
            int i = 0;
            object? value = ParseValue(json, ref i, exactIntegers);
            SkipWs(json, ref i);
            if (i != json.Length) throw new FormatException("trailing JSON");
            return value;
        }

        private static void SkipWs(string s, ref int i)
        {
            while (i < s.Length && char.IsWhiteSpace(s[i])) i++;
        }

        private static object? ParseValue(string s, ref int i, bool exact)
        {
            SkipWs(s, ref i);
            if (i >= s.Length) throw new FormatException("unexpected end of JSON");
            char c = s[i];
            if (c == '"') return ParseString(s, ref i);
            if (c == '{')
            {
                var obj = new Dictionary<string, object?>(StringComparer.Ordinal);
                i++;
                SkipWs(s, ref i);
                if (s[i] == '}') { i++; return obj; }
                while (true)
                {
                    SkipWs(s, ref i);
                    string key = ParseString(s, ref i);
                    SkipWs(s, ref i);
                    if (s[i] != ':') throw new FormatException("expected ':'");
                    i++;
                    obj[key] = ParseValue(s, ref i, exact);
                    SkipWs(s, ref i);
                    if (s[i] == ',') { i++; continue; }
                    if (s[i] == '}') { i++; return obj; }
                    throw new FormatException("expected ',' or '}'");
                }
            }
            if (c == '[')
            {
                var list = new List<object?>();
                i++;
                SkipWs(s, ref i);
                if (s[i] == ']') { i++; return list; }
                while (true)
                {
                    list.Add(ParseValue(s, ref i, exact));
                    SkipWs(s, ref i);
                    if (s[i] == ',') { i++; continue; }
                    if (s[i] == ']') { i++; return list; }
                    throw new FormatException("expected ',' or ']'");
                }
            }
            if (s.Length - i >= 4 && string.CompareOrdinal(s, i, "true", 0, 4) == 0) { i += 4; return true; }
            if (s.Length - i >= 5 && string.CompareOrdinal(s, i, "false", 0, 5) == 0) { i += 5; return false; }
            if (s.Length - i >= 4 && string.CompareOrdinal(s, i, "null", 0, 4) == 0) { i += 4; return null; }
            int start = i;
            while (i < s.Length && "+-0123456789.eE".IndexOf(s[i]) >= 0) i++;
            string number = s.Substring(start, i - start);
            if (exact && long.TryParse(number, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out long whole)
                && (whole >= (1L << 53) || whole <= -(1L << 53)))
                return whole;
            return double.Parse(number, CultureInfo.InvariantCulture);
        }

        private static string ParseString(string s, ref int i)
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
    }
}
