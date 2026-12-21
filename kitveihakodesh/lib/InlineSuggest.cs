using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Threading;
using KitveiHakodesh.Search.Native;

namespace KitveiHakodesh.Search
{
    /// <summary>One place an autocomplete looks, as the search's own filters; both null =
    /// the whole library.</summary>
    public sealed class CompletionRank
    {
        /// <summary>Books to look in; null = any book.</summary>
        public IReadOnlyList<long>? Books { get; set; }

        /// <summary>Catalog position ranges (inclusive) to look in; null = anywhere.</summary>
        public IReadOnlyList<(long From, long To)>? PositionRanges { get; set; }
    }

    /// <summary>Options of an autocomplete session (engine <c>CompletionOptions</c>).</summary>
    public sealed class CompletionOptions
    {
        /// <summary>The places to look, in order: the first one holding the typed phrase
        /// decides (a lower one is taken to quote it). Empty = the whole library.</summary>
        public IReadOnlyList<CompletionRank> Ranks { get; set; } = Array.Empty<CompletionRank>();

        /// <summary>More candidate lines than this in a place and the phrase is too common
        /// yet: the match stops and waits for more letters. Default 50.</summary>
        public int LineLimit { get; set; } = 50;

        /// <summary>Typed words before anything is looked up. Default 2.</summary>
        public int MinWords { get; set; } = 2;

        /// <summary>Most words offered at once. Default 8.</summary>
        public int MaxWords { get; set; } = 8;

        /// <summary>Docs examined in one <see cref="CompletionSession.Next"/> call before it
        /// pauses (call again to go on). Default 2,000,000.</summary>
        public long WorkLimit { get; set; } = 2_000_000;

        internal byte[] ToWire()
        {
            var w = new WireWriter().BeginObject().Name("ranks").BeginArray();
            foreach (CompletionRank r in Ranks.Count == 0 ? new[] { new CompletionRank() } : Ranks)
            {
                w.BeginObject().Name("books");
                if (r.Books == null) w.Null();
                else
                {
                    w.BeginArray();
                    foreach (long b in r.Books) w.ULong(checked((ulong)b));
                    w.End();
                }
                w.Name("position_ranges");
                if (r.PositionRanges == null) w.Null();
                else
                {
                    w.BeginArray();
                    foreach (var (from, to) in r.PositionRanges)
                        w.BeginArray().ULong(checked((ulong)from)).ULong(checked((ulong)to)).End();
                    w.End();
                }
                w.End();
            }
            w.End()
             .Field("line_limit", LineLimit)
             .Field("min_words", MinWords)
             .Field("max_words", MaxWords)
             .Field("work_limit", WorkLimit);
            return w.End().ToBytes();
        }
    }

    /// <summary>What an autocomplete call came to.</summary>
    public enum CompletionStepKind
    {
        /// <summary>Feed <see cref="CompletionStep.LineIds"/>' texts, then call again.</summary>
        NeedTexts,
        /// <summary>One continuation: <see cref="CompletionStep.Completion"/>.</summary>
        Found,
        /// <summary>The phrase is too common yet: wait for more letters.</summary>
        TooMany,
        /// <summary>The work limit was reached: call again (or set new text).</summary>
        Paused,
        /// <summary>More than one continuation: show nothing.</summary>
        Open,
        /// <summary>Not in the library (or too few words typed).</summary>
        None,
    }

    /// <summary>An offered continuation.</summary>
    public sealed class Completion
    {
        /// <summary>A line holding it.</summary>
        public long LineId { get; internal set; }

        /// <summary>The rank that decided (index into <see cref="CompletionOptions.Ranks"/>).</summary>
        public int Rank { get; internal set; }

        /// <summary>Where the offered words are in that line's raw text, in UTF-16 units: from
        /// the start of the half-typed word (or of the next word) to the end of the last one.</summary>
        public int Utf16Start { get; internal set; }

        /// <summary>End of the offered words in the line's raw text (UTF-16 units).</summary>
        public int Utf16End { get; internal set; }

        /// <summary>The offered words, normalized; the half-typed one whole.</summary>
        public IReadOnlyList<string> Words { get; internal set; } = Array.Empty<string>();

        /// <summary>Places holding the phrase in that rank. One: the source is certain.</summary>
        public int Places { get; internal set; }
    }

    /// <summary>One answer of <see cref="CompletionSession.Next"/>.</summary>
    public sealed class CompletionStep
    {
        public CompletionStepKind Kind { get; internal set; }

        /// <summary>For <see cref="CompletionStepKind.NeedTexts"/>: the lines to feed.</summary>
        public IReadOnlyList<long> LineIds { get; internal set; } = Array.Empty<long>();

        /// <summary>For <see cref="CompletionStepKind.Found"/>.</summary>
        public Completion? Completion { get; internal set; }
    }

    /// <summary>
    /// One typing run of autocomplete (engine <c>seforim_engine::inline_suggest</c>). It keeps the
    /// index as it was when opened; all it holds is in memory and freed by
    /// <see cref="Dispose"/>. Not thread-safe: use it from one thread at a time.
    /// </summary>
    public sealed unsafe class CompletionSession : IDisposable
    {
        private readonly CompletionHandle _handle;
        private readonly SeforimIndex _index;

        internal CompletionSession(CompletionHandle handle, SeforimIndex index)
        {
            _handle = handle;
            _index = index;
        }

        /// <summary>The text before the caret, from the paragraph's (or the last sentence's)
        /// start. A text ending inside a word leaves that word half typed.</summary>
        public void SetText(string text)
        {
            byte[] t = Interop.ToUtf8(text ?? "");
            fixed (byte* p = t)
                Interop.Check(NativeMethods.se_completion_set_text(_handle, p, (UIntPtr)t.Length));
        }

        /// <summary>The texts asked for (<see cref="CompletionStepKind.NeedTexts"/>); a null text
        /// = the line is no longer in the library. A line not given is asked for again.</summary>
        public void AddTexts(IEnumerable<(long LineId, string? Text)> texts)
        {
            var ids = new List<ulong>();
            var missing = new List<ulong>();
            var offsets = new List<ulong> { 0 };
            using var content = new MemoryStream();
            foreach (var (id, text) in texts)
            {
                if (text == null) { missing.Add(checked((ulong)id)); continue; }
                byte[] b = Encoding.UTF8.GetBytes(text);
                content.Write(b, 0, b.Length);
                ids.Add(checked((ulong)id));
                offsets.Add((ulong)content.Length);
            }
            ulong[] i = ids.ToArray(), o = offsets.ToArray(), m = missing.ToArray();
            byte[] c = content.ToArray();
            fixed (ulong* ip = i)
            fixed (ulong* op = o)
            fixed (ulong* mp = m)
            fixed (byte* cp = c)
                Interop.Check(NativeMethods.se_completion_add_texts(_handle, ip, (UIntPtr)i.Length, cp, (UIntPtr)c.Length, op,
                                                                    mp, (UIntPtr)m.Length));
        }

        /// <summary>Goes on until texts are needed or the answer is known. Cancelling
        /// <paramref name="ct"/> stops it (throws <see cref="OperationCanceledException"/>).</summary>
        public CompletionStep Next(CancellationToken ct = default)
        {
            ct.ThrowIfCancellationRequested();
            IntPtr result;
            if (!ct.CanBeCanceled)
                result = NativeMethods.se_completion_next(_handle, _index.Handle, IntPtr.Zero);
            else
            {
                using var token = NativeMethods.se_cancel_token_new();
                using var registration = ct.Register(s => NativeMethods.se_cancel_token_cancel(((CancelTokenHandle)s!).DangerousGetHandle()), token);
                result = NativeMethods.se_completion_next(_handle, _index.Handle, token.DangerousGetHandle());
            }
            return Read((Dictionary<string, object?>)Wire.Take(result)!);
        }

        private static CompletionStep Read(Dictionary<string, object?> o)
        {
            var step = new CompletionStep();
            switch ((string)o["kind"]!)
            {
                case "need_texts":
                    step.Kind = CompletionStepKind.NeedTexts;
                    var ids = new List<long>();
                    foreach (object? x in (List<object?>)o["line_ids"]!) ids.Add(Json.ToLong(x));
                    step.LineIds = ids;
                    break;
                case "found":
                    step.Kind = CompletionStepKind.Found;
                    var c = (Dictionary<string, object?>)o["completion"]!;
                    var words = new List<string>();
                    foreach (object? x in (List<object?>)c["words"]!) words.Add((string)x!);
                    step.Completion = new Completion
                    {
                        LineId = Json.ToLong(c["line_id"]),
                        Rank = (int)Json.ToLong(c["rank"]),
                        Utf16Start = (int)Json.ToLong(c["utf16_start"]),
                        Utf16End = (int)Json.ToLong(c["utf16_end"]),
                        Words = words,
                        Places = (int)Json.ToLong(c["places"]),
                    };
                    break;
                case "too_many": step.Kind = CompletionStepKind.TooMany; break;
                case "paused": step.Kind = CompletionStepKind.Paused; break;
                case "open": step.Kind = CompletionStepKind.Open; break;
                default: step.Kind = CompletionStepKind.None; break;
            }
            return step;
        }

        /// <summary>Frees the session and all it holds.</summary>
        public void Dispose() => _handle.Dispose();
    }

    public sealed unsafe partial class SeforimIndex
    {
        /// <summary>Starts an autocomplete run on the index as it is now (see
        /// <see cref="CompletionSession"/>).</summary>
        public CompletionSession Completion(CompletionOptions options)
        {
            if (options == null) throw new ArgumentNullException(nameof(options));
            byte[] json = options.ToWire();
            fixed (byte* j = json)
                return new CompletionSession(Interop.Check(NativeMethods.se_completion_open(_handle, j, (UIntPtr)json.Length)), this);
        }
    }
}
