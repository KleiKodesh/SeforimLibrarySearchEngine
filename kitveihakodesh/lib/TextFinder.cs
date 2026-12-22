using System;
using System.Collections.Generic;
using System.Threading;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>The matches of one text (<see cref="TextFinder.Find"/>).</summary>
    public sealed class TextMatch
    {
        internal TextMatch(int text, int[] marks) { Text = text; Marks = marks; }

        /// <summary>The text's index in the call.</summary>
        public int Text { get; }

        /// <summary>(start, length, term id) triples, offsets into the text (UTF-16 units, as .NET
        /// strings), document order; the term id indexes <see cref="TextMatches.Terms"/>.</summary>
        public int[] Marks { get; }
    }

    /// <summary>What <see cref="TextFinder.Find"/> found.</summary>
    public sealed class TextMatches
    {
        internal TextMatches(IReadOnlyList<TextMatch> matches, IReadOnlyList<string> terms, bool truncated, bool declined)
        {
            Matches = matches; Terms = terms; Truncated = truncated; Declined = declined;
        }

        /// <summary>The matching texts, in the given order.</summary>
        public IReadOnlyList<TextMatch> Matches { get; }

        /// <summary>The terms the marks name (term id = index).</summary>
        public IReadOnlyList<string> Terms { get; }

        /// <summary>A word's expansion hit its cap (as <see cref="SearchInfo.Truncated"/>).</summary>
        public bool Truncated { get; }

        /// <summary>The request cannot be answered without an index (a substring search).</summary>
        public bool Declined { get; }
    }

    /// <summary>
    /// Find in texts with no index (a book view, a PDF page, a folder's files): the library
    /// search's <see cref="SearchOptions"/> (words with their signs - wildcards, grammar,
    /// fuzzy, spelling variants, alternatives - phrases, distance, order, proximity, word match,
    /// negative words) run on the given texts by the same engine code as the library search,
    /// so the matches equal the indexed search's on these texts. Each text is its own document
    /// (a match never runs from one text into the next; cross-line and same-section matching,
    /// books, catalog places, resume and the order option do not apply); the matches come in the given order,
    /// every occurrence in a matching text marked.
    /// </summary>
    public static class TextFinder
    {
        /// <summary>The texts that match <paramref name="options"/>, with every occurrence.
        /// Cancelling <paramref name="ct"/> throws <see cref="OperationCanceledException"/>.</summary>
        public static unsafe TextMatches Find(SearchOptions options, IReadOnlyList<string> texts, CancellationToken ct = default)
        {
            if (options == null) throw new ArgumentNullException(nameof(options));
            if (texts == null) throw new ArgumentNullException(nameof(texts));
            ct.ThrowIfCancellationRequested();
            using var token = NativeMethods.se_cancel_token_new();
            using var registration = ct.CanBeCanceled
                ? ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token)
                : default;
            byte[] request = options.ToWire();
            IntPtr result;
            fixed (byte* r = request)
            {
                byte* rp = r;
                result = SearchSession.WithTexts(texts, (p, l) =>
                    NativeMethods.se_find_in_texts(rp, (UIntPtr)request.Length, p, l, (UIntPtr)texts.Count, token));
            }
            var o = (Dictionary<string, object?>)Wire.Take(result, true)!;
            var matches = new List<TextMatch>();
            foreach (var m in (List<object?>)o["matches"]!)
            {
                var d = (Dictionary<string, object?>)m!;
                var raw = (List<object?>)d["marks"]!;
                var marks = new int[raw.Count];
                for (int i = 0; i < marks.Length; i++) marks[i] = (int)Json.ToLong(raw[i]);
                matches.Add(new TextMatch((int)Json.ToLong(d["text"]), marks));
            }
            var terms = new List<string>();
            foreach (var t in (List<object?>)o["terms"]!) terms.Add((string)t!);
            return new TextMatches(matches, terms, (bool)o["truncated"]!, (bool)o["declined"]!);
        }
    }
}
