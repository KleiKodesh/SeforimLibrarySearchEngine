// semantic-selftest: every call of the C# semantic search API against the small installed set
// dev/semantic-test-library writes (mock embedding), on a native library built with
// `--no-default-features --features semantic-test`. .NET 10 only (NativeLibrary).
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text.Json;
using KitveiHakodesh.Search.Semantic;

namespace SeforimSearch.Demo
{
    internal static partial class SelfTest
    {
        /// <summary><c>semantic-selftest &lt;fixture.json&gt; &lt;native library&gt; [--msgpack]</c>
        /// (args here start after the command). Exit 0 = all checks passed.</summary>
        public static int RunSemantic(string[] args)
        {
#if NET
            if (args.Length < 2) { Console.Error.WriteLine("usage: semantic-selftest <fixture.json> <native library> [--msgpack]"); return 2; }
            string native = Path.GetFullPath(args[1]);
            NativeLibrary.SetDllImportResolver(typeof(SemanticEngine).Assembly,
                (name, _, _) => name == "seforim_search_native" ? NativeLibrary.Load(native) : IntPtr.Zero);

            if (args.Length > 2 && args[2] == "--msgpack") KitveiHakodesh.Search.NativeAbi.UseMessagePack();

            using var doc = JsonDocument.Parse(File.ReadAllText(args[0]));
            string vectors = doc.RootElement.GetProperty("vectors_dir").GetString()!;
            long version = doc.RootElement.GetProperty("library_version").GetInt64();
            var lines = new List<(long Book, string Text)>();
            foreach (var l in doc.RootElement.GetProperty("lines").EnumerateArray()) lines.Add((l[0].GetInt64(), l[1].GetString()!));

            int failed = 0;
            void Ok(bool ok, string what) { Console.WriteLine((ok ? "ok   " : "FAIL ") + what); if (!ok) failed++; }
            void Throws(string kind, Action a, string what)
            {
                try { a(); Ok(false, what + " (no error)"); }
                catch (SemanticSearchException e) { Ok(e.Kind == kind, what + " -> " + e.Kind + ": " + e.Message); }
            }

            var info = SemanticEngine.VectorsInfo(vectors)!;
            Ok(Convert.ToInt64(info["library_version"]) == version, "vectors_info library_version");
            Ok(SemanticEngine.VectorsInfo(vectors + "_none") == null, "vectors_info of nothing is null");
            Ok(Convert.ToInt64(SemanticEngine.Coverage(vectors)["books_covered"]) > 0, "coverage");
            Ok(((List<object?>)SemanticEngine.CoveredBooks(vectors)["book_ids"]!).Count > 0, "covered_books");
            Ok(SemanticEngine.CoveredBooksStamp(vectors) != null, "covered_books_stamp");
            var span = SemanticEngine.WindowSpan(lines[4].Text, 0);
            Ok(span == null || span.Value.Start <= span.Value.End, "window_span");
            Throws("not_found", () => SemanticEngine.Open(vectors + "_none"), "open of nothing");

            using (var engine = SemanticEngine.Open(vectors))
            {
                Ok(engine.LibraryVersion == version, "library_version");
                Ok(Convert.ToInt64(engine.Info["library_version"]) == version, "info");
                Ok(!string.IsNullOrEmpty(engine.ModelInfo["family_id"] as string), "model_info");
                Ok(engine.Reload()["reloaded"] is false, "reload");
                string query = lines[4].Text;
                var result = engine.Search(query, k: 5);
                Ok(result.Hits.Count > 0 && result.Hits[0].BookId == lines[4].Book, "search finds the line's book first");
                var onlyBook = engine.Search(query, k: 5, books: new[] { lines[0].Book });
                Ok(System.Linq.Enumerable.All(onlyBook.Hits, h => h.BookId == lines[0].Book), "search within books");
                var first = result.Hits[0];
                Ok(engine.Similar(first.BookId, first.LineIndex, k: 3).Hits.Count > 0, "similar");
                var near = engine.Nearest(new Dictionary<string, object?>
                {
                    ["points"] = new List<object?> { new Dictionary<string, object?> { ["text"] = query } },
                    ["top_k"] = 3, ["pool"] = "Best", ["max_candidates"] = 100,
                });
                Ok(((List<object?>)near["hits"]!).Count > 0, "nearest");
                var emb = engine.Embed(new[] { query, lines[3].Text });
                Ok(emb.Count == 2 && emb[0].Length == Convert.ToInt64(engine.Info["embedding_dim"]), "embed");
                Throws("engine", () => engine.QueryTokens(new[] { query }), "query_tokens (the stand-in has no tokenizer)");
                Ok(engine.Highlights(query, new[] { query, lines[3].Text }).Count == 2, "highlights");
                Ok(engine.HighlightsNow(query, new[] { query }).Highlights.Count == 1, "highlights_now");
                Ok(engine.Verify().ContainsKey("generation"), "verify");
                Ok(engine.Compact()["compacted"] is bool, "compact");
                Ok(engine.RetirePrevious().ContainsKey("generation"), "retire_previous");
                using var cancel = new SemanticCancelToken();
                cancel.Cancel();
                Throws("cancelled", () => engine.Search(query, cancel: cancel), "cancelled search");
            }

            HybridChecks(vectors, lines, Ok);

            string tmp = Path.Combine(Path.GetTempPath(), "semantic-selftest-update-" + Environment.ProcessId);
            using (var update = SemanticUpdate.Start(Path.Combine(tmp, "vectors"), 30, "http://127.0.0.1:9/catalog.json",
                       "http://127.0.0.1:9/repos/a/b", networkRetryDelays: Array.Empty<TimeSpan>(), failWhenBusy: true))
            {
                try { update.Wait(); Ok(false, "update against nothing fails"); }
                catch (SemanticSearchException e) { Ok(true, "update against nothing fails -> " + e.Kind); }
                Ok(update.Progress.State == "failed" && update.Progress.Error != null, "update progress");
            }
            try { Directory.Delete(tmp, true); } catch (IOException) { } catch (UnauthorizedAccessException) { }

            Console.WriteLine(failed == 0 ? "all passed" : failed + " failed");
            return failed == 0 ? 0 : 1;
#else
            Console.Error.WriteLine("semantic-selftest runs on .NET 10 only");
            return 2;
#endif
        }

        /// <summary>Hybrid search: a line index of the set's lines (books 2 and 3; book 1's text holds a
        /// Divine Name), positions dense per book in line order, searched with the set.</summary>
        private static void HybridChecks(string vectors, List<(long Book, string Text)> lines, Action<bool, string> ok)
        {
            string dir = Path.Combine(Path.GetTempPath(), "semantic-selftest-hybrid-" + Environment.ProcessId);
            var options = new KitveiHakodesh.Search.IndexOptions();
            var at = new Dictionary<long, long>();
            var docs = new List<KitveiHakodesh.Search.LineDocument>();
            var where = new Dictionary<(long, long), string>();
            foreach (var (book, text) in lines)
            {
                long line = at.TryGetValue(book, out var n) ? n : 0;
                at[book] = line + 1;
                if (book == 1) continue;
                where[(book, line)] = text;
                docs.Add(new KitveiHakodesh.Search.LineDocument
                {
                    LineId = 1000 + docs.Count, Position = 1000 + docs.Count, BookId = book, Text = text,
                });
            }
            using (var index = KitveiHakodesh.Search.SeforimIndex.Create(dir, options))
            {
                using (var writer = index.OpenWriter())
                {
                    foreach (var d in docs) writer.Add(d);
                    writer.Commit();
                }
                index.Reload();
                string query = where[(2, 0)];
                string word = query.Split(' ')[1];
                KitveiHakodesh.Search.HybridSearchRequest Request() => new KitveiHakodesh.Search.HybridSearchRequest
                {
                    FullText = new KitveiHakodesh.Search.SearchOptions(new[] { new KitveiHakodesh.Search.WordSpec(word) }) { Books = new List<long> { 2, 3 } },
                    Query = query, K = 20,
                };
                using var engine = SemanticEngine.Open(vectors);
                var r = index.HybridSearch(Request(), engine);
                ok(r.SemanticAvailable && r.Mode == KitveiHakodesh.Search.HybridMode.Hybrid, "hybrid: both sides ran");
                ok(r.Hits.Count > 1 && r.Hits[0].BookId == 2 && r.Hits[0].LineIndex == 0
                   && r.Hits[0].Source == KitveiHakodesh.Search.HybridSource.Both && r.Hits[0].LineId.HasValue,
                   "hybrid: the line both sides found comes first");
                ok(r.FullTextTotal >= 1 && r.Total >= r.Hits.Count, "hybrid: counts");
                ok(System.Linq.Enumerable.All(r.Hits, h => h.BookId == 2 || h.BookId == 3), "hybrid: books");
                var page = Request(); page.K = 1; page.Offset = 1;
                var second = index.HybridSearch(page, engine);
                ok(second.Hits.Count == 1 && second.Hits[0].BookId == r.Hits[1].BookId && second.Hits[0].LineIndex == r.Hits[1].LineIndex, "hybrid: paging");
                var voted = Request(); voted.Mode = KitveiHakodesh.Search.HybridMode.Semantic;
                voted.Votes.Add(new KitveiHakodesh.Search.HybridVote(where[(3, 150)], true));
                var v = index.HybridSearch(voted, engine);
                ok(v.Hits.Count > 0 && v.Hits[0].BookId == 3 && v.Hits[0].LineIndex == 150, "hybrid: a vote moves the marked line first");
                var ordered = Request(); ordered.Order = KitveiHakodesh.Search.HybridOrder.Books; ordered.BookOrder = new long[] { 3, 2 };
                var o = index.HybridSearch(ordered, engine);
                ok(o.Hits.Count > 0 && o.Hits[0].BookId == 3, "hybrid: books order");
                var alone = index.HybridSearch(Request());
                ok(!alone.SemanticAvailable && alone.Mode == KitveiHakodesh.Search.HybridMode.Lexical && alone.Hits.Count >= 1, "hybrid: without a set, the full-text lines alone");
                using var cts = new System.Threading.CancellationTokenSource();
                cts.Cancel();
                try { index.HybridSearch(Request(), engine, cts.Token); ok(false, "hybrid: cancelled (no error)"); }
                catch (OperationCanceledException) { ok(true, "hybrid: cancelled"); }
                var bad = Request(); bad.LineIndexColumn = "nope";
                try { index.HybridSearch(bad, engine); ok(false, "hybrid: unknown column (no error)"); }
                catch (KitveiHakodesh.Search.SeforimEngineException e) { ok(e.Message.Contains("nope"), "hybrid: unknown column -> " + e.Message); }
            }
            try { Directory.Delete(dir, true); } catch (IOException) { } catch (UnauthorizedAccessException) { }
        }
    }
}
