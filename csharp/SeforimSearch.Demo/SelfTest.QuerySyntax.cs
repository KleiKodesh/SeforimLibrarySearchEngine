using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using SeforimSearch.Demo.Host;
using SeforimSearch.Engine;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>Appendix H step 3: the demo's FtsLib-syntax parser (<see cref="FtsQuerySyntax"/>)
        /// sends <see cref="SearchOptions.Terms"/>; for every parity query (tools/parity/queries*.txt)
        /// the search from the query string and the search from the parsed terms give the same hits
        /// and the same matched terms per group, on an index built from the queries' own words. The
        /// syntax the query string never had (<c>-word</c>, <c>&gt;N</c>) is checked against its
        /// explicit options.</summary>
        private static void QuerySyntaxTest(string unusedDb, string dir)
        {
            string? parity = null;
            for (var d = new DirectoryInfo(AppContext.BaseDirectory); d != null; d = d.Parent)
                if (Directory.Exists(Path.Combine(d.FullName, "tools", "parity"))) { parity = Path.Combine(d.FullName, "tools", "parity"); break; }
            Check(parity != null, "tools/parity not found above " + AppContext.BaseDirectory);
            var queries = new List<(string Query, int? Distance)>();
            foreach (var file in Directory.GetFiles(parity!, "queries*.txt").OrderBy(f => f, StringComparer.Ordinal))
                foreach (var line in File.ReadAllLines(file))
                {
                    if (line.Trim().Length == 0 || line.TrimStart().StartsWith("#", StringComparison.Ordinal)) continue;
                    var parts = line.Split('\t');
                    queries.Add((parts[0], parts.Length > 1 && int.TryParse(parts[1], out int n) ? n : (int?)null));
                }
            Check(queries.Count > 100, "parity queries read: " + queries.Count);
            queries.AddRange(new (string, int?)[]
            {
                ("alpha | delta gamma", null), ("\"alpha beta\" gamma", null), ("^beta", null), ("al?ha *eta", null),
                ("%alpha gamma%", null), ("beta~ gamma~2", null), ("a | | b", null), ("alpha /a.b/", null),
            });

            // lines: every query's words (operators as spaces), alone and next to the next query's
            var words = queries.Select(q => new string(q.Query.Select(c => "*?%~|\"-><".IndexOf(c) >= 0 ? ' ' : c).ToArray()).Trim()).ToList();
            var texts = new List<string> { "alpha beta gamma", "alpha gamma beta delta", "alpha delta", "omega alpha x y gamma" };
            for (int i = 0; i < words.Count; i++)
            {
                texts.Add(words[i]);
                texts.Add(words[i] + " x " + words[(i + 1) % words.Count]);
            }
            using var index = SeforimIndex.Create(Path.Combine(dir, "query-syntax-" + Guid.NewGuid().ToString("N")));
            using (var w = index.OpenWriter(50_000_000, 1))
            {
                for (int i = 0; i < texts.Count; i++)
                    w.Add(new LineDocument { LineId = i + 1, Position = i, BookId = 1 + i % 3, Text = texts[i] });
                w.Commit(null);
            }

            string Run(SearchOptions o)
            {
                using var s = index.Search(o);
                var ids = s.AllHits().Select(h => h.LineId);
                return string.Join(",", ids) + " | " + string.Join(";", s.GetGroupTerms().Select(g => string.Join(",", g)));
            }

            int found = 0;
            var diffs = new List<string>();
            foreach (var (q, distance) in queries)
            {
                string a = Run(new SearchOptions(q) { MaxWordDistance = distance });
                string b = Run(new SearchOptions(FtsQuerySyntax.Terms(q)) { MaxWordDistance = distance });
                if (a != b) diffs.Add($"query #{queries.IndexOf((q, distance))}: {a.Length} vs {b.Length} chars");
                if (!a.StartsWith(" |", StringComparison.Ordinal)) found++;
            }
            Check(diffs.Count == 0, $"{diffs.Count} of {queries.Count} queries differ: " + string.Join("; ", diffs.Take(5)));
            Check(found > queries.Count / 2, $"most queries find lines: {found} of {queries.Count}");

            // the syntax the query string never had, against its explicit options
            Check(Run(new SearchOptions(FtsQuerySyntax.Terms("alpha -delta")))
                  == Run(new SearchOptions("alpha") { Exclude = new ExcludeOptions("delta") }), "-word = the negative query");
            Check(Run(new SearchOptions(FtsQuerySyntax.Terms("alpha >1 gamma")))
                  == Run(new SearchOptions("alpha gamma") { Proximity = Proximity.Ordered(new[] { 1 }) }), ">N = an ordered gap");
            var t = FtsQuerySyntax.Terms("a >1 b >5 c");
            Check(t.Select(x => x.Options.GapToNext).SequenceEqual(new int?[] { 1, 5, null }), "gaps");
            t = FtsQuerySyntax.Terms("\"a b\" c \"d e\"");
            Check(t.Select(x => x.Options.Phrase).SequenceEqual(new int?[] { 0, 0, null, 1, 1 }), "phrase ids");
            t = FtsQuerySyntax.Terms("a | b c");
            Check(t.Count == 2 && t[0].Options.AlternativeWords.Single().Text == "b", "| = an alternative");
            t = FtsQuerySyntax.Terms("ab* cd~2 %ef gh -^ij");
            Check(t[0].Options.Wildcard == "ab*" && t[1].Text == "cd" && t[1].Options.FuzzyDistance == 2
                  && t[2].Options.FtsLibGrammarPrefixes && !t[2].Options.FtsLibGrammarSuffixes && t[3].Text == "gh"
                  && t[4].Options.Exclude == true && t[4].Options.KtivMaleHaser == true, "flags from syntax");
            foreach (var bad in new[] { ">3 a", "a >x b", "a >1", "a >1 >2 b", "a -b >1 c", "a >1 -b" })
            {
                bool threw = false;
                try { FtsQuerySyntax.Terms(bad); } catch (FormatException) { threw = true; }
                Check(threw, "syntax error: " + bad);
            }
        }
    }
}
