using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using System.Text.RegularExpressions;

namespace KitveiHakodesh.SeforimDbReading.OtzariaIndex
{
    /// <summary>One <c>line_note</c> row of a line (schema 7), as an index of Otzaria's layout reads it.</summary>
    public readonly struct OtzariaLineNote
    {
        public OtzariaLineNote(int charPos, bool hasMarker, string body)
        {
            CharPos = charPos; HasMarker = hasMarker; Body = body ?? "";
        }

        /// <summary><c>line_note.charPos</c>: UTF-16 offset in the stored line, an HTML entity counted as one
        /// unit; negative when absent.</summary>
        public int CharPos { get; }

        /// <summary><c>line_note.hasMarker</c>: the note had a marker sup in the line.</summary>
        public bool HasMarker { get; }

        /// <summary>The footnote body (HTML).</summary>
        public string Body { get; }
    }

    /// <summary>
    /// Footnotes laid out as Otzaria indexes them: the C# twin of the Dart package's
    /// <c>otzaria/lib/note_layout.dart</c> (<c>rehydrateLineNotes</c>, <c>footnoteRanges</c>,
    /// <c>otzariaNoteParts</c>) and <c>note_ids.dart</c> (<c>lineHoldsFootnoteBody</c>), rule for rule, so an
    /// index Kitvei HaKodesh builds in Otzaria's format holds the same documents as Otzaria's own build, and
    /// the texts it gives back for a line are the texts indexed. Dart's regular expressions are JavaScript's
    /// (non-unicode mode): <c>\b</c> is an ASCII word boundary and <c>\s</c> JavaScript's white space, spelled
    /// out here because .NET's differ. The parity check (demo <c>otzaria-feed</c> against the Dart demo's
    /// <c>otzaria_feed.dart</c>) compares the two feeds document by document.
    /// </summary>
    public static class OtzariaNoteLayout
    {
        // JavaScript's \s (Dart RegExp, non-unicode mode), the class note_layout.dart spells as _space
        private const string JsSpace = @"[\t\n\x0B\x0C\r \u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]";
        // \b before / after an ASCII word char, case-sensitive classes (IgnoreCase would add Kelvin / long s)
        private const string WordBefore = @"(?<!(?-i:[A-Za-z0-9_]))";
        private const string WordAfter = @"(?!(?-i:[A-Za-z0-9_]))";
        private const RegexOptions Opts = RegexOptions.IgnoreCase | RegexOptions.Singleline | RegexOptions.CultureInvariant;

        private static readonly Regex Sup = new Regex("<sup" + WordAfter + "[^>]*>.*?</sup>", Opts);
        private static readonly Regex Marker = new Regex(
            "<sup" + WordAfter + "[^>]*" + WordBefore + "footnote-marker" + WordAfter + "[^>]*>.*?</sup>", Opts);
        private static readonly Regex BodyStart = new Regex(
            @"\G" + JsSpace + "*<i" + WordAfter + "[^>]*" + WordBefore + "class" + JsSpace + "*=" + JsSpace + "*\"[^\"]*"
            + WordBefore + "footnote" + WordAfter, Opts);
        // note_ids.dart: a footnote body element, and a <sup> element
        private static readonly Regex FootnoteBody = new Regex(
            "<i" + WordAfter + "[^>]*" + WordBefore + "class" + JsSpace + "*=" + JsSpace + "*\"[^\"]*" + WordBefore
            + "footnote" + WordAfter + "[^\"]*\"[^>]*>.*?</i>", Opts);
        private static readonly Regex TagOrEntity = new Regex("<[^>]*>|&[^;]+;", RegexOptions.Singleline | RegexOptions.CultureInvariant);

        /// <summary>Closing tags a body may be put after (inline formatting); a closing block tag stays after
        /// the body, so the body stays in its paragraph.</summary>
        private static readonly HashSet<string> InlineTags = new HashSet<string>(StringComparer.Ordinal)
        {
            "b", "i", "em", "strong", "u", "s", "strike", "span", "sup", "sub", "small", "big", "font",
            "del", "ins", "a", "abbr", "acronym", "cite", "code", "dfn", "kbd", "q", "samp", "tt", "var",
            "mark", "bdi", "bdo", "ruby", "rt", "rp",
        };

        private static readonly HashSet<string> VoidTags = new HashSet<string>(StringComparer.Ordinal)
        {
            "br", "hr", "img", "input", "meta", "link", "wbr", "area", "base", "embed", "param", "source", "track", "col",
        };

        /// <summary>True when <paramref name="line"/> already holds a footnote body of its own outside any
        /// <c>&lt;sup&gt;</c> (note_ids.dart <c>lineHoldsFootnoteBody</c>): no <c>line_note</c> body is put back
        /// into it.</summary>
        public static bool LineHoldsFootnoteBody(string line)
        {
            if (line.IndexOf("<i", StringComparison.Ordinal) < 0 && line.IndexOf("<I", StringComparison.Ordinal) < 0) return false;
            var bodies = FootnoteBody.Matches(line);
            if (bodies.Count == 0) return false;
            var sups = Sup.Matches(line);
            foreach (Match b in bodies)
            {
                bool inSup = false;
                foreach (Match s in sups)
                    if (s.Index <= b.Index && b.Index < s.Index + s.Length) { inSup = true; break; }
                if (!inSup) return true;
            }
            return false;
        }

        private static bool IsHigh(int u) => u >= 0xD800 && u <= 0xDBFF;

        /// <summary>Where a body goes: an offset in the line, and whether it falls between the two halves of a
        /// surrogate pair.</summary>
        private readonly struct At : IComparable<At>, IEquatable<At>
        {
            public At(int at, bool splits = false) { Offset = at; Splits = splits; }
            public int Offset { get; }
            public bool Splits { get; }
            public int CompareTo(At o) => Offset != o.Offset ? Offset.CompareTo(o.Offset) : (Splits ? 1 : 0) - (o.Splits ? 1 : 0);
            public bool Equals(At o) => Offset == o.Offset && Splits == o.Splits;
            public override bool Equals(object? obj) => obj is At o && Equals(o);
            public override int GetHashCode() => Offset * 2 + (Splits ? 1 : 0);
        }

        /// <summary>After <paramref name="visible"/> visible UTF-16 units of <paramref name="html"/> (tags take
        /// none, an entity of under 10 units takes one), past the inline closing tags right after.</summary>
        private static At InsertionPoint(string html, int visible)
        {
            int len = html.Length;
            int seen = 0, i = 0;
            while (i < len && seen < visible)
            {
                char c = html[i];
                if (c == '<')
                {
                    int close = html.IndexOf('>', i);
                    if (close < 0) return new At(len);
                    i = close + 1;
                    continue;
                }
                if (c == '&')
                {
                    int end = html.IndexOf(';', i + 1);
                    i = end >= 0 && end - i < 10 ? end + 1 : i + 1;
                }
                else if (IsHigh(c) && i + 1 < len)
                {
                    if (seen + 1 == visible) return new At(i, true);
                    seen++;
                    i += 2;
                }
                else
                {
                    i++;
                }
                seen++;
            }
            if (seen < visible) return new At(len);
            return new At(AfterInlineClosings(html, i));
        }

        private static int AfterInlineClosings(string html, int at)
        {
            while (at + 1 < html.Length && html[at] == '<' && html[at + 1] == '/')
            {
                int close = html.IndexOf('>', at);
                if (close < 0) break;
                if (!InlineTags.Contains(DartString.ToLower(DartString.TrimRight(html.Substring(at + 2, close - at - 2))))) break;
                at = close + 1;
            }
            return at;
        }

        private static bool OnlyTagsBetween(string html, int at, int end)
        {
            while (at < end)
            {
                if (html[at] != '<') return false;
                int close = html.IndexOf('>', at);
                if (close < 0 || close >= end) return false;
                at = close + 1;
            }
            return at == end;
        }

        /// <summary><paramref name="line"/> with its <c>line_note</c> bodies (in <c>noteIndex</c> order) put back
        /// as <c>&lt;i class="footnote"&gt;body&lt;/i&gt;</c> by Otzaria's rule (note_layout.dart
        /// <c>rehydrateLineNotes</c>); null when unchanged (no notes, or the line already holds a body outside a
        /// sup).</summary>
        public static string? RehydrateLineNotes(string line, IReadOnlyList<OtzariaLineNote> notes)
        {
            if (notes.Count == 0 || LineHoldsFootnoteBody(line)) return null;
            var sups = new List<Match>();
            foreach (Match m in Sup.Matches(line)) sups.Add(m);
            var markers = new List<Match>();
            foreach (Match m in Marker.Matches(line))
                if (!BodyStart.Match(line, m.Index + m.Length).Success) markers.Add(m);
            int anchored = 0;
            bool hasPrevious = false;
            int previousPos = 0;
            At previousAt = default;
            var inserts = new List<(At At, int Order)>();
            for (int order = 0; order < notes.Count; order++)
            {
                var note = notes[order];
                Match? marker = note.HasMarker && anchored < markers.Count ? markers[anchored] : null;
                At at;
                if (note.CharPos >= 0)
                {
                    at = InsertionPoint(line, note.CharPos);
                    // a body never goes inside a sup: past the sup the scan stopped in, or (only across
                    // complete empty tags) past this note's own empty marker
                    Match? inside = null;
                    foreach (var s in sups) if (s.Index + s.Length > at.Offset) { inside = s; break; }
                    Match? sup = inside != null && inside.Index < at.Offset ? inside : null;
                    if (sup == null && marker != null && at.Offset <= marker.Index && OnlyTagsBetween(line, at.Offset, marker.Index))
                        sup = marker;
                    if (sup != null) at = new At(AfterInlineClosings(line, sup.Index + sup.Length));
                    // bodies sharing a charPos keep their order
                    if (hasPrevious && previousPos == note.CharPos && previousAt.CompareTo(at) > 0) at = previousAt;
                    hasPrevious = true; previousPos = note.CharPos; previousAt = at;
                }
                else
                {
                    at = marker != null ? new At(marker.Index + marker.Length) : new At(line.Length);
                    hasPrevious = false;
                }
                if (note.HasMarker) anchored++;
                inserts.Add((at, order));
            }
            inserts.Sort((a, b) =>
            {
                int c = a.At.CompareTo(b.At);
                return c != 0 ? c : a.Order.CompareTo(b.Order);
            });
            var o = new StringBuilder(line.Length + 64);
            int last = 0;
            for (int n = 0; n < inserts.Count; n++)
            {
                var (at, order) = inserts[n];
                o.Append(line, last, at.Offset - last);
                last = at.Offset;
                // a cut inside a surrogate pair: each lone half reads as U+FFFD
                if (at.Splits && (n == 0 || !inserts[n - 1].At.Equals(at))) o.Append('\uFFFD');
                o.Append("<i class=\"footnote\">").Append(notes[order].Body).Append("</i>");
                if (at.Splits && (n + 1 == inserts.Count || !inserts[n + 1].At.Equals(at)))
                {
                    o.Append('\uFFFD');
                    last += 2;
                }
            }
            o.Append(line, last, line.Length - last);
            return o.ToString();
        }

        /// <summary>Whether the attributes text <paramref name="attrs"/> has <paramref name="cls"/> among its
        /// <c>class</c> values (ASCII case-insensitive).</summary>
        private static bool HasClass(string attrs, string cls)
        {
            string a = attrs;
            while (a.Length > 0)
            {
                a = DartString.TrimLeft(a);
                int end = IndexOfJsSpaceOr(a, '=');
                if (end < 0) end = a.Length;
                string name = a.Substring(0, end);
                a = DartString.TrimLeft(a.Substring(end));
                if (!a.StartsWith("=", StringComparison.Ordinal))
                {
                    if (end == 0) return false;
                    continue;
                }
                a = DartString.TrimLeft(a.Substring(1));
                string value;
                if (a.StartsWith("\"", StringComparison.Ordinal) || a.StartsWith("'", StringComparison.Ordinal))
                {
                    int close = a.IndexOf(a[0], 1);
                    if (close < 0) return false;
                    value = a.Substring(1, close - 1);
                    a = a.Substring(close + 1);
                }
                else
                {
                    int e = IndexOfJsSpaceOr(a, null);
                    if (e < 0) e = a.Length;
                    value = a.Substring(0, e);
                    a = a.Substring(e);
                }
                if (DartString.ToLower(name) == "class")
                {
                    foreach (string w in value.Split(new[] { ' ', '\t', '\n', '\f', '\r' }, StringSplitOptions.None))
                        if (DartString.ToLower(w) == cls) return true;
                    return false;
                }
            }
            return false;
        }

        private static int IndexOfJsSpaceOr(string s, char? also)
        {
            for (int i = 0; i < s.Length; i++)
                if (DartString.IsJsSpace(s[i]) || (also.HasValue && s[i] == also.Value)) return i;
            return -1;
        }

        private static string? TagName(string body)
        {
            int n = 0;
            while (n < body.Length && ((body[n] >= 'A' && body[n] <= 'Z') || (body[n] >= 'a' && body[n] <= 'z') || (body[n] >= '0' && body[n] <= '9'))) n++;
            return n == 0 ? null : body.Substring(0, n);
        }

        /// <summary>The content ranges (start, end) of <paramref name="html"/>'s footnote markers
        /// (<c>&lt;sup&gt;</c> of class <c>footnote-marker</c>) and bodies (an element of class <c>footnote</c>
        /// outside a sup), outermost only, in order (note_layout.dart <c>footnoteRanges</c>).</summary>
        public static List<(int Start, int End)> FootnoteRanges(string html)
        {
            var result = new List<(int, int)>();
            if (DartString.ToLower(html).IndexOf("footnote", StringComparison.Ordinal) < 0) return result;
            var stack = new List<(string Name, int Start, bool Kind)>();
            int at = 0;
            while (true)
            {
                int lt = html.IndexOf('<', at);
                if (lt < 0) break;
                int gt = html.IndexOf('>', lt);
                if (gt < 0) break;
                at = gt + 1;
                string body = html.Substring(lt + 1, gt - lt - 1);
                bool closing = body.StartsWith("/", StringComparison.Ordinal);
                if (closing) body = body.Substring(1);
                string? rawName = TagName(body);
                if (rawName == null) continue;
                string name = DartString.ToLower(rawName);
                if (closing)
                {
                    int i = stack.Count - 1;
                    while (i >= 0 && stack[i].Name != name) i--;
                    if (i < 0)
                    {
                        stack.Clear();
                        continue;
                    }
                    var open = stack[i];
                    if (open.Kind && open.Start < lt) result.Add((open.Start, lt));
                    stack.RemoveRange(i, stack.Count - i);
                    continue;
                }
                if (DartString.TrimRight(body).EndsWith("/", StringComparison.Ordinal) || VoidTags.Contains(name)) continue;
                string attrs = body.Substring(rawName.Length);
                bool inside = false, inSup = false;
                foreach (var o in stack) { if (o.Kind) inside = true; if (o.Name == "sup") inSup = true; }
                bool kind = !inside
                    && ((name == "sup" && HasClass(attrs, "footnote-marker"))
                        || (!inSup && name != "sup" && HasClass(attrs, "footnote")));
                if (!kind && stack.Count == 0 && name != "sup") continue;
                stack.Add((name, gt + 1, kind));
            }
            return result;
        }

        /// <summary>True when <paramref name="s"/> holds a letter or digit (Unicode categories L* and N*, by code
        /// point: Dart's <c>[\p{L}\p{N}]</c> in unicode mode).</summary>
        private static bool HasWordChar(string s)
        {
            for (int i = 0; i < s.Length; i++)
            {
                var cat = CharUnicodeInfo.GetUnicodeCategory(s, i);
                switch (cat)
                {
                    case UnicodeCategory.UppercaseLetter:
                    case UnicodeCategory.LowercaseLetter:
                    case UnicodeCategory.TitlecaseLetter:
                    case UnicodeCategory.ModifierLetter:
                    case UnicodeCategory.OtherLetter:
                    case UnicodeCategory.DecimalDigitNumber:
                    case UnicodeCategory.LetterNumber:
                    case UnicodeCategory.OtherNumber:
                        return true;
                }
                if (char.IsHighSurrogate(s[i]) && i + 1 < s.Length && char.IsLowSurrogate(s[i + 1])) i++;
            }
            return false;
        }

        /// <summary><paramref name="line"/> (stored HTML) with its <c>line_note</c> rows as Otzaria indexes it
        /// (note_layout.dart <c>otzariaNoteParts</c>): the line with every footnote marker's and body's content
        /// cut out (a space in its place), and one part per run of adjacent markers / bodies, each run's
        /// contents joined by spaces. A line with no marker, body or note: (<paramref name="line"/>, null).</summary>
        public static (string Text, List<string>? Parts) NoteParts(string line, IReadOnlyList<OtzariaLineNote>? notes)
        {
            string html = notes == null || notes.Count == 0 ? line : RehydrateLineNotes(line, notes) ?? line;
            var ranges = FootnoteRanges(html);
            if (ranges.Count == 0) return (html, null);
            var body = new StringBuilder(html.Length);
            var domains = new List<string>();
            StringBuilder? domain = null;
            int last = 0;
            foreach (var (start, end) in ranges)
            {
                string between = html.Substring(last, start - last);
                body.Append(between).Append(' ');
                string content = html.Substring(start, end - start);
                if (domain != null && !HasWordChar(TagOrEntity.Replace(between, " ")))
                {
                    domain.Append(' ').Append(content);
                }
                else
                {
                    if (domain != null) domains.Add(domain.ToString());
                    domain = new StringBuilder(content);
                }
                last = end;
            }
            domains.Add(domain!.ToString());
            body.Append(html, last, html.Length - last);
            return (body.ToString(), domains);
        }

        /// <summary><see cref="NoteParts"/> as the one text an index of Otzaria's layout reads for the line, and
        /// the text a reader gives back for it (<see cref="KitveiHakodesh.Search.LineParts.Join"/>).</summary>
        public static string LaidOutText(string line, IReadOnlyList<OtzariaLineNote>? notes)
        {
            var (text, parts) = NoteParts(line, notes);
            return KitveiHakodesh.Search.LineParts.Join(text, parts);
        }
    }

    /// <summary>Dart's string operations where .NET's differ: <c>trimLeft</c> / <c>trimRight</c> (Unicode
    /// White_Space and U+FEFF), <c>toLowerCase</c> (culture-free), JavaScript's <c>\s</c>.</summary>
    internal static class DartString
    {
        /// <summary>Dart's trim set: Unicode White_Space plus the BOM.</summary>
        public static bool IsDartWhitespace(char c) =>
            (c >= '\t' && c <= '\r') || c == ' ' || c == '\u0085' || c == '\u00A0' || c == '\u1680'
            || (c >= '\u2000' && c <= '\u200A') || c == '\u2028' || c == '\u2029' || c == '\u202F' || c == '\u205F'
            || c == '\u3000' || c == '\uFEFF';

        /// <summary>JavaScript's <c>\s</c> (no U+0085).</summary>
        public static bool IsJsSpace(char c) => c != '\u0085' && IsDartWhitespace(c);

        public static string TrimLeft(string s)
        {
            int i = 0;
            while (i < s.Length && IsDartWhitespace(s[i])) i++;
            return i == 0 ? s : s.Substring(i);
        }

        public static string TrimRight(string s)
        {
            int e = s.Length;
            while (e > 0 && IsDartWhitespace(s[e - 1])) e--;
            return e == s.Length ? s : s.Substring(0, e);
        }

        public static string ToLower(string s) => s.ToLowerInvariant();
    }
}
