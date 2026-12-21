using System;
using System.Collections.Generic;
using System.IO;
using System.Text.Json;
using SeforimSearch.Engine;

namespace KitveiHakodesh.Demo
{
    internal static partial class SelfTest
    {
        /// <summary>The scope key rule (C ABI 44: the host's, in the package's writer) over the
        /// shared cases <c>testdata/scope_keys.json</c> (the same file checks the Rust lookups,
        /// Dart and KitveiHakodesh): every step runs through the real writer on a temp index
        /// (as the Rust reference test: no refresh, so the segments are the commits'); the key
        /// the writer sent with each added line is checked at its step, and the key STORED for
        /// every surviving line is read back after a final commit.</summary>
        private static void ScopeKeysTest(string unusedDb, string dir)
        {
            string file = FindScopeKeysFile();
            using var doc = JsonDocument.Parse(File.ReadAllText(file));
            var cases = doc.RootElement.GetProperty("cases");
            Check(cases.GetArrayLength() >= 10, "scope_keys.json: at least 10 cases, got " + cases.GetArrayLength());
            string root = Path.Combine(dir, "scope-keys-" + Guid.NewGuid().ToString("N"));
            int adds = 0;
            foreach (var c in cases.EnumerateArray())
            {
                string name = c.GetProperty("name").GetString()!;
                using var index = SeforimIndex.Create(Path.Combine(root, name));
                var writer = index.OpenWriter(50_000_000, 1);
                // id -> (group, expected key) of the lines queued since the last commit / committed
                var pending = new Dictionary<long, (long Group, long Expect)>();
                var committed = new Dictionary<long, (long Group, long Expect)>();
                try
                {
                    int n = 0;
                    foreach (var step in c.GetProperty("steps").EnumerateArray())
                    {
                        string at = "case " + name + " step " + n++;
                        string op = step.GetProperty("op").GetString()!;
                        switch (op)
                        {
                            case "add":
                            {
                                long id = step.GetProperty("id").GetInt64(), group = step.GetProperty("group").GetInt64();
                                long expect = step.GetProperty("expect").GetInt64();
                                var anchor = step.GetProperty("anchor");
                                writer.Add(new LineDocument
                                {
                                    LineId = id,
                                    BookId = group,
                                    Position = step.GetProperty("sort").GetInt64(),
                                    Text = step.GetProperty("text").GetString()!,
                                    SectionOf = anchor.ValueKind == JsonValueKind.Null ? (long?)null : anchor.GetInt64(),
                                });
                                Check(writer.LastScopeKey == expect, at + ": line " + id + " got key " + writer.LastScopeKey + ", expected " + expect);
                                pending[id] = (group, expect);
                                adds++;
                                break;
                            }
                            case "delete_group":
                            {
                                long group = step.GetProperty("group").GetInt64();
                                writer.DeleteBook(group);
                                foreach (var map in new[] { pending, committed })
                                    foreach (long id in map.Where(e => e.Value.Group == group).Select(e => e.Key).ToList())
                                        map.Remove(id);
                                break;
                            }
                            case "commit":
                                writer.Commit();
                                foreach (var e in pending) committed[e.Key] = e.Value;
                                pending.Clear();
                                break;
                            case "rollback":
                                writer.Rollback();
                                pending.Clear();
                                break;
                            case "reopen_writer":
                                writer.Dispose();
                                pending.Clear();
                                writer = index.OpenWriter(50_000_000, 1);
                                break;
                            default:
                                throw new InvalidOperationException(at + ": unknown op " + op);
                        }
                    }
                    writer.Commit();
                    foreach (var e in pending) committed[e.Key] = e.Value;
                }
                finally
                {
                    writer.Dispose();
                }
                index.Reload();
                foreach (var e in committed)
                {
                    long? stored = index.ScopeOf(e.Key);
                    Check(stored == e.Value.Expect, "case " + name + ": after the last commit line " + e.Key + " stored key " +
                          (stored.HasValue ? stored.Value.ToString() : "none") + ", expected " + e.Value.Expect);
                }
            }
            Check(adds > 100, "scope_keys.json: adds run " + adds);

            // the caller's own key is stored as is and the next plain line continues from it;
            // the two index lookups
            using (var index = SeforimIndex.Create(Path.Combine(root, "override")))
            {
                using (var w = index.OpenWriter(50_000_000, 1))
                {
                    w.Add(new LineDocument { LineId = 1, BookId = 1, Position = 0, Text = "<h1>a</h1>" });
                    w.Add(new LineDocument { LineId = 2, BookId = 1, Position = 1, Text = "body", ScopeKey = 77 });
                    w.Add(new LineDocument { LineId = 3, BookId = 1, Position = 2, Text = "body" });
                    w.Add(new LineDocument { LineId = 4, BookId = 1, Position = 3, Text = "<h2>b</h2>", ScopeKey = 77 });
                    w.Add(new LineDocument { LineId = 5, BookId = 9, Position = 4, Text = "note", SectionOf = 3 });
                    w.Commit();
                }
                index.Reload();
                Check(index.ScopeOf(1) == 1 && index.ScopeOf(2) == 77 && index.ScopeOf(3) == 77 && index.ScopeOf(4) == 77
                      && index.ScopeOf(5) == 77, "a caller's scope key is stored as is and continued");
                Check(index.ScopeOf(999) == null, "no such line: no scope key");
                Check(index.ScopeBefore(1, 1) == 1 && index.ScopeBefore(1, 100) == 77 && index.ScopeBefore(1, 0) == null
                      && index.ScopeBefore(2, 100) == null, "scope before a position");
            }
        }

        /// <summary>The repo's <c>testdata/scope_keys.json</c>, found by walking up from the
        /// executable's directory (then the current directory).</summary>
        private static string FindScopeKeysFile()
        {
            foreach (string start in new[] { AppContext.BaseDirectory, Directory.GetCurrentDirectory() })
                for (var d = new DirectoryInfo(start); d != null; d = d.Parent)
                {
                    string file = Path.Combine(d.FullName, "testdata", "scope_keys.json");
                    if (File.Exists(file)) return file;
                }
            throw new InvalidOperationException("testdata/scope_keys.json not found above " + AppContext.BaseDirectory +
                                                " or " + Directory.GetCurrentDirectory() + " (run the selftest from a repo checkout)");
        }
    }
}
