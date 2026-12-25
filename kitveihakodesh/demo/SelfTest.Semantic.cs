// semantic-selftest: every call of the C# semantic search API against the small installed set
// dev/semantic-test-library writes (mock embedding), on a native library built with
// `--no-default-features --features semantic-test,faiss`. .NET 10 only (NativeLibrary).
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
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
            Ok(info.LibraryVersion == version && info.Format == "keyed" && info.ModelsInstalled.Contains("int8"), "vectors_info (typed, format keyed)");
            Ok(SemanticEngine.VectorsInfo(vectors + "_none") == null, "vectors_info of nothing is null");
            Ok(SemanticEngine.VectorsFormat(vectors) == "keyed" && SemanticEngine.VectorsFormat(vectors + "_none") == null, "vectors_format");
            var coverage = SemanticEngine.Coverage(vectors);
            Ok(coverage.BooksCovered > 0 && coverage.Ratio > 0 && coverage.VectorsLibraryVersion == version, "coverage (typed)");
            var covered = SemanticEngine.CoveredBooks(vectors);
            Ok(covered.BookIds.Count > 0 && covered.SetKey.Length > 0, "covered_books (typed)");
            Ok(SemanticEngine.CoveredBooksStamp(vectors) != null, "covered_books_stamp");
            var span = SemanticEngine.WindowSpan(lines[4].Text, 0);
            Ok(span == null || span.Value.Start <= span.Value.End, "window_span");
            var passages = SemanticEngine.WindowPassages(new (string, IReadOnlyList<KitveiHakodesh.Search.HybridBookNote>?, byte)[]
            {
                ("<b>בְּרֵאשִׁית</b>  בָּרָא<br>אדם וחוה", new[] { new KitveiHakodesh.Search.HybridBookNote(7, 11, false, "הערת שוליים") }, 0),
                ("שורה של חלון אחד בלבד בספר", null, 1),
            });
            Ok(passages.Count == 2 && passages[0] == "בְּרֵאשִׁיתהערת שוליים בָּרָא אדם וחוה" && passages[1] == null, "window_passages");
            Throws("not_found", () => SemanticEngine.Open(vectors + "_none"), "open of nothing");

            using (var engine = SemanticEngine.Open(vectors))
            {
                Ok(engine.LibraryVersion == version, "library_version");
                var engineInfo = engine.Info;
                Ok(engineInfo.LibraryVersion == version && engineInfo.ModelFamily == info.ModelFamily && engineInfo.EmbeddingDim > 0, "info (typed)");
                var model = engine.ModelInfo;
                Ok(model.FamilyId == info.ModelFamily && model.Quantization == "int8" && model.License.Count == 1, "model_info (typed, licence)");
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
                Ok(emb.Count == 2 && emb[0].Length == engine.Info.EmbeddingDim, "embed");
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

            // Updates through the host's HTTP (HttpClient to the stand-in GitHub), check-only, a mirror
            // folder (vectors the user has on a drive), and the query model run with no set.
            var root = doc.RootElement;
            string catalogUrl = root.GetProperty("catalog_url").GetString()!, apiBase = root.GetProperty("api_base").GetString()!;
            string webBase = root.GetProperty("web_base").GetString()!, mirrorDir = root.GetProperty("mirror_dir").GetString()!;
            string modelDir = root.GetProperty("model_dir").GetString()!;
            using var http = new HttpClient(new StandIn(root.GetProperty("port").GetInt32()) { InnerHandler = new HttpClientHandler() });
            SemanticUpdateRequest Request(string dir, long v) => new SemanticUpdateRequest(dir, v, catalogUrl, apiBase)
            { WebBase = webBase, NetworkRetryDelays = Array.Empty<TimeSpan>(), FailWhenBusy = true };

            using (var update = SemanticUpdate.Start(new SemanticUpdateRequest(vectors, version + 1, catalogUrl, apiBase)
                   { WebBase = webBase, HostHttp = true, CheckOnly = true, NetworkRetryDelays = Array.Empty<TimeSpan>(), FailWhenBusy = true }))
            {
                update.ServeHttp(http);
                var check = update.Wait();
                var plan = check.Plan;
                Ok(!check.Updated && check.From == version && plan != null && plan.Releases.Count == 1 && plan.Releases[0].From == version
                   && plan.Releases[0].To == version + 1 && plan.Releases[0].ReleaseTag.Contains("delta") && plan.ModelBytes == 0
                   && plan.Bytes == plan.Releases[0].Bytes && plan.Bytes > 0, "check only: the delta planned (tag, bytes), nothing downloaded");
                Ok(SemanticEngine.VectorsInfo(vectors)!.LibraryVersion == version, "check only: the set unchanged");
            }
            string fresh = Path.Combine(tmp, "host-http");
            var hostRequest = Request(fresh, version);
            hostRequest.HostHttp = true;
            using (var update = SemanticUpdate.Start(hostRequest))
            {
                update.ServeHttp(http);
                var outcome = update.Wait();
                Ok(outcome.Updated && outcome.To == version && outcome.Packages.Count == 1 && outcome.Packages[0].From == null
                   && outcome.DownloadedBytes > 0 && outcome.Model != null && outcome.Model.Downloaded && outcome.Plan == null,
                   "update through the host's HTTP (typed outcome)");
                Ok(update.Progress.State == "done", "update progress done");
                Ok(SemanticEngine.VectorsFormat(fresh) == "keyed", "the update installed a keyed set");
            }
            using (var update = SemanticUpdate.Start(hostRequest))
            {
                using var stop = new CancellationTokenSource();
                stop.Cancel();
                update.ServeHttp(http, stop.Token);
                try { update.Wait(); Ok(false, "a cancelled update fails"); }
                catch (SemanticSearchException e) { Ok(e.Kind == "cancelled", "a cancelled update -> " + e.Kind); }
            }
            string fromMirror = Path.Combine(tmp, "from-mirror");
            var mirrorCheck = Request(fromMirror, version + 1);
            mirrorCheck.MirrorDir = mirrorDir;
            mirrorCheck.CheckOnly = true;
            using (var update = SemanticUpdate.Start(mirrorCheck))
            {
                var check = update.Wait();
                Ok(check.From == null && check.Plan != null && check.Plan.ModelBytes > 0 && check.Plan.Releases.Count == 1
                   && check.Plan.Releases[0].From == null && check.Plan.Releases[0].To == version + 1, "mirror folder: check only");
            }
            mirrorCheck.CheckOnly = false;
            using (var update = SemanticUpdate.Start(mirrorCheck))
            {
                var outcome = update.Wait();
                Ok(outcome.Updated && outcome.To == version + 1, "mirror folder: installed the vectors the user has");
                Ok(SemanticEngine.VectorsInfo(fromMirror)!.LibraryVersion == version + 1, "mirror folder: the set is at the new version");
            }
            mirrorCheck.MirrorDir = Path.Combine(tmp, "no-mirror");
            Throws("not_found", () => SemanticUpdate.Start(mirrorCheck).Dispose(), "a folder with no mirror index");

            var ran = SemanticEngine.ModelCheck(modelDir, text: lines[4].Text);
            Ok(ran.FamilyId == info.ModelFamily && ran.EmbeddingDim > 0 && Math.Abs(ran.Norm - 1) < 1e-3 && ran.Quantization == "int8", "model check with no set");
            Throws("model_missing", () => SemanticEngine.ModelCheck(Path.Combine(tmp, "no-model")), "model check of nothing");

            try { Directory.Delete(tmp, true); } catch (IOException) { } catch (UnauthorizedAccessException) { }

            Console.WriteLine(failed == 0 ? "all passed" : failed + " failed");
            return failed == 0 ? 0 : 1;
#else
            Console.Error.WriteLine("semantic-selftest runs on .NET 10 only");
            return 2;
#endif
        }

#if NET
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
                    ScopeKey = 1 + book * 2 + line % 2, // two sections a book: its even lines and its odd ones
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
                // issue #55 item 205: how the full-text side was served reaches the host
                ok(r.FullTextInfo != null && !r.FullTextInfo.Declined && r.FullTextInfo.Notices != null, "hybrid: the full-text side's info");
                ok(System.Linq.Enumerable.All(r.Hits, h => h.BookId == 2 || h.BookId == 3), "hybrid: books");
                var page = Request(); page.K = 1; page.Offset = 1;
                var second = index.HybridSearch(page, engine);
                ok(second.Hits.Count == 1 && second.Hits[0].BookId == r.Hits[1].BookId && second.Hits[0].LineIndex == r.Hits[1].LineIndex, "hybrid: paging");
                var voted = Request(); voted.Mode = KitveiHakodesh.Search.HybridMode.Semantic;
                voted.Votes.Add(new KitveiHakodesh.Search.HybridVote(where[(3, 150)], true));
                var v = index.HybridSearch(voted, engine);
                ok(v.Hits.Count > 0 && v.Hits[0].BookId == 3 && v.Hits[0].LineIndex == 150, "hybrid: a vote moves the marked line first");
                var grouping = new KitveiHakodesh.Search.HybridSearchRequest
                {
                    Query = query, K = 20, Mode = KitveiHakodesh.Search.HybridMode.Semantic,
                    Grouping = KitveiHakodesh.Search.HybridGrouping.SameSection,
                };
                var groups = index.HybridSearch(grouping, engine).Hits;
                var members = System.Linq.Enumerable.ToList(System.Linq.Enumerable.SelectMany(groups, h => h.Merged));
                ok(System.Linq.Enumerable.All(groups, h => System.Linq.Enumerable.All(h.Merged, m => m.BookId == h.BookId && m.LineIndex % 2 == h.LineIndex % 2)),
                   "hybrid: semantic lines group by their section in the index");
                ok(members.Count > 0 && System.Linq.Enumerable.All(members, m => m.SemanticScore.HasValue && m.Window.HasValue),
                   "hybrid: grouped lines carry their own vector score and window");
                var ordered = Request(); ordered.Order = KitveiHakodesh.Search.HybridOrder.Books; ordered.BookOrder = new long[] { 3, 2 };
                var o = index.HybridSearch(ordered, engine);
                ok(o.Hits.Count > 0 && o.Hits[0].BookId == 3, "hybrid: books order");
                var alone = index.HybridSearch(Request());
                var wordsOnly = Request(); wordsOnly.Mode = KitveiHakodesh.Search.HybridMode.Lexical;
                ok(index.HybridSearch(wordsOnly, engine).SemanticSkipped && !alone.SemanticSkipped && !r.SemanticSkipped, "hybrid: skipped is not unavailable");
                ok(!alone.SemanticAvailable && alone.Mode == KitveiHakodesh.Search.HybridMode.Lexical && alone.Hits.Count >= 1, "hybrid: without a set, the full-text lines alone");
                using var cts = new System.Threading.CancellationTokenSource();
                cts.Cancel();
                try { index.HybridSearch(Request(), engine, cts.Token); ok(false, "hybrid: cancelled (no error)"); }
                catch (OperationCanceledException) { ok(true, "hybrid: cancelled"); }
                using (var session = new KitveiHakodesh.Search.HybridSession(Request()))
                {
                    var seen = new HashSet<(long, long)>();
                    bool dup = false;
                    int offset = 0;
                    KitveiHakodesh.Search.HybridSearchResult p;
                    do
                    {
                        p = session.Page(index, offset, 7, engine);
                        foreach (var h in p.Hits) dup |= !seen.Add((h.BookId, h.LineIndex));
                        offset += p.Hits.Count;
                    } while (p.HasMore && p.Hits.Count > 0 && offset < 400);
                    ok(!dup && seen.Count > 7 && !p.HasMore, "hybrid session: pages continue without repeats (" + seen.Count + " lines)");
                    var first = session.Page(index, 0, 7, engine);
                    ok(first.Hits.Count == 7 && first.Hits[0].BookId == 2 && first.Hits[0].LineIndex == 0, "hybrid session: a held page again");
                    session.SetVotes(new[] { new KitveiHakodesh.Search.HybridVote(where[(3, 150)], true) });
                    var again = session.Page(index, 0, 7, engine);
                    ok(again.Hits.Count == 7 && again.Hits[0].LineIndex == first.Hits[0].LineIndex, "hybrid session: votes keep the shown lines");
                    ok(!again.Truncated, "hybrid session: a short list is not cut");
                }
                using (var session = new KitveiHakodesh.Search.HybridSession(Request()))
                {
                    var held = session.Page(index, 0, 7, engine);
                    using (var writer = index.OpenWriter())
                    {
                        writer.Add(new KitveiHakodesh.Search.LineDocument { LineId = 999, Position = 999, BookId = 2, Text = query });
                        writer.Commit();
                    }
                    index.Reload();
                    ok(session.Page(index, 0, 7, engine).Hits.Count == held.Hits.Count, "hybrid session: a held page after the index changed");
                    try { session.Page(index, 150, 7, engine); ok(false, "hybrid session: stale after the index changed (no error)"); }
                    catch (Exception e) when (e.Message.Contains("stale session")) { ok(true, "hybrid session: a wider window after the index changed -> " + e.Message); }
                }
                // The host gives the full-text lines' texts (the index stores none): only the
                // window's pool is asked for; the async page answers as the sync one.
                var textOf = new Dictionary<long, string>();
                foreach (var d in docs) textOf[d.LineId] = d.Text;
                var asked = new List<long>();
                IReadOnlyList<string?> Texts(IReadOnlyList<long> ids)
                {
                    asked.AddRange(ids);
                    var t = new string?[ids.Count];
                    for (int i = 0; i < ids.Count; i++) t[i] = textOf.TryGetValue(ids[i], out var x) ? x : null;
                    return t;
                }
                // the Best preset reads the texts (phrase / rare-word bonuses); the default one does not
                var texted = Request(); texted.HostTexts = true; texted.Profile = "Best";
                var plainTexted = Request(); plainTexted.HostTexts = true;
                using (var c = new KitveiHakodesh.Search.HybridSession(plainTexted, Texts))
                {
                    var p0 = c.Page(index, 0, 7, engine);
                    ok(p0.Hits.Count == 7 && asked.Count == 0, "host texts: none asked when the ranking reads none (" + asked.Count + " asked)");
                }
                try { new KitveiHakodesh.Search.HybridSession(texted).Dispose(); ok(false, "host texts: no text source (no error)"); }
                catch (ArgumentException) { ok(true, "host texts: a session needs a text source"); }
                using (var a = new KitveiHakodesh.Search.HybridSession(texted, Texts))
                using (var b = new KitveiHakodesh.Search.HybridSession(texted, Texts))
                {
                    var p = a.Page(index, 0, 7, engine);
                    ok(p.Hits.Count == 7 && asked.Count > 0 && asked.Count <= 200, "host texts: the page ranks after the window's texts (" + asked.Count + " asked)");
                    var q = b.PageAsync(index, 0, 7, engine).GetAwaiter().GetResult();
                    bool same = p.Hits.Count == q.Hits.Count;
                    for (int i = 0; same && i < p.Hits.Count; i++)
                        same = p.Hits[i].BookId == q.Hits[i].BookId && p.Hits[i].LineIndex == q.Hits[i].LineIndex && p.Hits[i].Score == q.Hits[i].Score;
                    ok(same, "host texts: PageAsync gives the same page");
                }
                var once = index.HybridSearchAsync(texted, Texts, engine).GetAwaiter().GetResult();
                ok(once.Hits.Count > 0, "host texts: one async search");
                var closed = SemanticEngine.Open(vectors);
                closed.Dispose();
                try { index.HybridSearch(Request(), closed); ok(false, "hybrid: a closed engine (no error)"); }
                catch (ObjectDisposedException) { ok(true, "hybrid: a closed engine -> ObjectDisposedException"); }
                var bad = Request(); bad.LineIndexColumn = "nope";
                try { index.HybridSearch(bad, engine); ok(false, "hybrid: unknown column (no error)"); }
                catch (KitveiHakodesh.Search.SeforimEngineException e) { ok(e.Message.Contains("nope"), "hybrid: unknown column -> " + e.Message); }
            }
            try { Directory.Delete(dir, true); } catch (IOException) { } catch (UnauthorizedAccessException) { }
        }
#endif

#if NET
        /// <summary>The host's HTTP stack pointed at the stand-in GitHub: https://host/path goes to
        /// http://127.0.0.1:port/host/path.</summary>
        private sealed class StandIn : DelegatingHandler
        {
            private readonly int _port;
            public StandIn(int port) { _port = port; }

            protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
            {
                var uri = request.RequestUri!;
                request.RequestUri = new Uri($"http://127.0.0.1:{_port}/{uri.Host}{uri.PathAndQuery}");
                return base.SendAsync(request, cancellationToken);
            }
        }
#endif
    }
}
