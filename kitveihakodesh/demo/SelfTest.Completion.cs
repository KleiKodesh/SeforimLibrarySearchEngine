using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Threading;
using KitveiHakodesh.Search;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Autocomplete through the C ABI (64): texts asked and fed, the first rank
        /// deciding, two continuations showing nothing, a line gone, a cancelled call.</summary>
        private static void CompletionTest(string unusedDb, string dir)
        {
            string root = Path.Combine(dir, "completion-" + Guid.NewGuid().ToString("N"));
            var texts = new Dictionary<long, string>
            {
                [1] = "aa bb cc dd",
                [2] = "aa bb xx yy",
                [3] = "ee ff gg hh",
                [4] = "ee ff kk ll",
                [5] = "mm nn oo pp",
            };
            using var index = SeforimIndex.Create(Path.Combine(root, "lib"));
            using (var w = index.OpenWriter(50_000_000, 1))
            {
                foreach (var kv in texts)
                    w.Add(new LineDocument { LineId = kv.Key, Position = kv.Key, BookId = kv.Key == 1 ? 1 : 2, Text = kv.Value });
                w.Commit();
            }
            index.Reload();

            CompletionStep Type(CompletionSession s, string text, Func<long, string?>? textOf = null)
            {
                s.SetText(text);
                for (int round = 0; ; round++)
                {
                    var step = s.Next();
                    if (step.Kind != CompletionStepKind.NeedTexts) return step;
                    Check(round < 5, "texts are asked for again and again");
                    s.AddTexts(step.LineIds.Select(id => (id, (textOf ?? (i => texts[i]))(id))));
                }
            }

            var ranks = new CompletionOptions { Ranks = new[] { new CompletionRank { Books = new long[] { 1 } }, new CompletionRank() } };
            using (var s = index.Completion(ranks))
            {
                var found = Type(s, "aa bb c");   // two finished words before a lookup
                Check(Type(s, "aa b").Kind == CompletionStepKind.None, "one finished word: nothing looked up");
                Check(found.Kind == CompletionStepKind.Found, "the first rank holds the phrase: " + found.Kind);
                Check(string.Join(" ", found.Completion!.Words) == "cc dd", "book 1 decides: " + string.Join(" ", found.Completion.Words));
                Check(found.Completion.LineId == 1 && found.Completion.Rank == 0 && found.Completion.Places == 1, "line 1, rank 0, one place");
                Check(found.Completion.Utf16Start == 6 && found.Completion.Utf16End == 11, "offsets of the offered words in the line");
                var ranked = Type(s, "aa bb ");   // book 2 goes on differently: only the rank order picks book 1
                Check(ranked.Kind == CompletionStepKind.Found && string.Join(" ", ranked.Completion!.Words) == "cc dd"
                      && ranked.Completion.Rank == 0, "the first rank decides over a lower one: " + ranked.Kind);
                Check(Type(s, "ee ff ").Kind == CompletionStepKind.Open, "two continuations show nothing");
                Check(Type(s, "mm nn ").Kind == CompletionStepKind.Found, "one line, the whole library");
                Check(Type(s, "qq rr ").Kind == CompletionStepKind.None, "a phrase that is nowhere");
            }
            using (var s = index.Completion(new CompletionOptions()))
            {
                var gone = Type(s, "ee ff ", id => id == 4 ? null : texts[id]);
                Check(gone.Kind == CompletionStepKind.Found && gone.Completion!.Words[0] == "gg", "a line no longer in the library does not count");
            }
            using (var s = index.Completion(new CompletionOptions()))
            {
                using var cts = new CancellationTokenSource();
                cts.Cancel();
                s.SetText("aa bb ");
                bool cancelled = false;
                try { s.Next(cts.Token); }
                catch (OperationCanceledException) { cancelled = true; }
                Check(cancelled, "a cancelled call throws");
                Check(Type(s, "aa bb ").Kind == CompletionStepKind.Open, "the session goes on after a cancel");
            }
        }
    }
}
