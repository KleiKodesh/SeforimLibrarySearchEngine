"""Model watcher: finds models, recipes and formats that Otzaria, Pardes or Zayit publish and this
engine does not support (semantic/supported-models.json), and opens one GitHub issue per new finding.

Run by .github/workflows/model-watch.yml. Needs GH_TOKEN and GITHUB_REPOSITORY; --dry-run only prints.
"""
import json
import os
import re
import subprocess
import sys
import time
import urllib.request

OTZARIA_CATALOG = "https://raw.githubusercontent.com/Otzaria/otzaria/dev/assets/semantic/catalog.json"
PARDES_FEED = "https://efrul.github.io/Pardes/semantic.json"
ZAYIT_REPO = "kdroidFilter/SeforimLibrary"
ISSUE_LABEL = "unsupported-model"


class NetworkError(Exception):
    """A source could not be reached: the run fails, no issue is opened."""


def fetch_json(url):
    req = urllib.request.Request(url, headers={"User-Agent": "model-watch"})
    last = None
    for attempt in range(4):
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                raw = r.read()
            break
        except OSError as e:  # URLError, HTTPError, timeouts
            last = e
            time.sleep(10 * (attempt + 1))
    else:
        raise NetworkError(f"{url}: {last}")
    return json.loads(raw)


def gh_json(*args):
    out = subprocess.run(["gh", *args], check=True, capture_output=True, text=True).stdout
    return json.loads(out) if out.strip() else None


def check_otzaria(sup):
    """Every catalog profile must have a recipe and contract this engine runs."""
    s = sup["otzaria"]
    cat = fetch_json(OTZARIA_CATALOG)
    found = []
    if cat.get("schemaVersion") not in s["catalogSchemaVersions"]:
        found.append(("Otzaria catalog schema " + str(cat.get("schemaVersion")),
                      f"Otzaria's model catalog uses schemaVersion {cat.get('schemaVersion')}; supported: {s['catalogSchemaVersions']}."))
        return found
    recipes = {(r["chunkingIdentity"], r["normalizationVersion"], r["embeddingTextVersion"]) for r in s["recipes"]}
    for p in cat.get("profiles", []):
        pid = p.get("id", "?")
        try:
            ident = json.loads(p.get("identityJson", "{}"))
        except json.JSONDecodeError:
            found.append((f"Otzaria model {pid}", f"Profile `{pid}`: identityJson does not parse."))
            continue
        problems = []
        key = (ident.get("chunking_identity"), ident.get("normalization_version"), ident.get("embedding_text_version"))
        if key not in recipes:
            problems.append(f"text recipe {key} (chunking identity, normalization, embedding text) is unknown")
        for field, allowed in (("pooling", s["pooling"]), ("max_tokens", s["maxTokens"]), ("query_max_tokens", s["queryMaxTokens"])):
            if ident.get(field) not in allowed:
                problems.append(f"{field} = {ident.get(field)!r}, supported {allowed}")
        dim = ident.get("embedding_dim")
        if not isinstance(dim, int) or not 1 <= dim <= s["maxEmbeddingDim"]:
            problems.append(f"embedding_dim = {dim!r}, supported 1..{s['maxEmbeddingDim']}")
        if ident.get("family_id") in s["bundledFamilies"]:
            problems.append(f"family `{ident.get('family_id')}` is a bundled family; a catalog profile must use a new one")
        if not re.match(r"^vectors-[a-z0-9][a-z0-9-]*-$", p.get("vectorReleasePrefix", "")):
            problems.append(f"vectorReleasePrefix {p.get('vectorReleasePrefix')!r} has an unknown form")
        if not str(p.get("baseUrl", "")).startswith("https://github.com/Otzaria/otzaria-semantic-search/releases/download/"):
            problems.append(f"baseUrl {p.get('baseUrl')!r} is not Otzaria's model releases")
        graph = p.get("graph") or {}
        if not str(graph.get("name", "")).endswith(".onnx") or (p.get("tokenizer") or {}).get("name") != "tokenizer.json":
            problems.append("model files are not one .onnx graph plus tokenizer.json")
        quants = [q.get("quantization") for q in ident.get("query_packages", []) if isinstance(q, dict)]
        if not any(q in s["queryQuantization"] for q in quants):
            problems.append(f"query packages {quants}, need one of {s['queryQuantization']}")
        if problems:
            found.append((f"Otzaria model {pid}",
                          f"Otzaria's catalog (revision {cat.get('revision')}) lists profile `{pid}` "
                          f"(family `{ident.get('family_id')}`), which this engine can't run:\n\n- "
                          + "\n- ".join(problems)))
    return found


def check_pardes(sup):
    """The newest pack must have a tag form, manifest format, model format and cleaner we read."""
    s = sup["pardes"]
    feed = fetch_json(PARDES_FEED)
    # As the app picks: releases only, packs only (tag "semantic-..."), newest first.
    packs = sorted((r for r in feed.get("releases", [])
                    if not r.get("prerelease") and r.get("tag_name", "").startswith("semantic-")),
                   key=lambda r: r.get("published_at", ""), reverse=True)
    if not packs:
        return [("Pardes: no pack found", "Pardes's pack list has no `semantic-*` release; its publishing may have changed.")]
    r = packs[0]
    tag = r["tag_name"]
    problems = []
    if not any(re.match(p, tag) for p in s["tagPatterns"]):
        problems.append(f"tag form `{tag}` is not one we download (patterns {s['tagPatterns']}): "
                        "the newest pack is skipped by the app")
    man_url = next((a["browser_download_url"] for a in r.get("assets", [])
                    if a["name"] == "pardes-semantic.tar.zst.manifest.json"), None)
    model = "?"
    if man_url is None:
        problems.append("no pardes-semantic.tar.zst.manifest.json in the release")
    else:
        m = fetch_json(man_url)
        model = m.get("model", "?")
        if m.get("formatVersion") not in s["packManifestFormatVersions"]:
            problems.append(f"pack manifest formatVersion {m.get('formatVersion')}, supported {s['packManifestFormatVersions']}")
        if m.get("modelFormat") not in s["modelFormats"]:
            problems.append(f"modelFormat {m.get('modelFormat')}, supported {s['modelFormats']}")
        cleaner = model.rsplit("/", 1)[-1] if "/" in model else ""
        if cleaner not in s["cleaners"]:
            problems.append(f"query cleaner `{cleaner}`, supported {s['cleaners']}")
    if not problems:
        return []
    return [(f"Pardes pack {tag}",
             f"Pardes's newest pack `{tag}` (model `{model}`) can't be used by this engine:\n\n- " + "\n- ".join(problems)
             + f"\n\n{r.get('html_url', '')}")]


def check_zayit(sup):
    """Zayit ships its model inside the library bundle: flag any model file or new manifest field in its newest release."""
    s = sup["zayit"]
    rel = gh_json("api", f"repos/{ZAYIT_REPO}/releases/latest")
    tag = rel["tag_name"]
    problems = []
    names = [a["name"] for a in rel.get("assets", [])]
    model_files = [n for n in names if re.search(r"(\.onnx|embed|vector|semantic)", n, re.I)]
    for n in model_files:
        if n not in s["models"]:
            problems.append(f"release file `{n}` looks like a model or vector file")
    man = next((a for a in rel.get("assets", []) if a["name"].endswith(".manifest.json")), None)
    if man is not None:
        raw = subprocess.run(["gh", "release", "download", tag, "-R", ZAYIT_REPO, "-p", man["name"], "-O", "-"],
                             check=True, capture_output=True, text=True).stdout
        m = json.loads(raw)
        if m.get("formatVersion") not in s["bundleManifestFormatVersions"]:
            problems.append(f"bundle manifest formatVersion {m.get('formatVersion')}, supported {s['bundleManifestFormatVersions']}")
        extra = sorted(set(m) - set(s["bundleManifestKeys"]))
        if extra:
            problems.append(f"bundle manifest has new fields {extra} (a model or vectors may now be described there)")
    if not problems:
        return []
    return [(f"Zayit release {tag}",
             f"Zayit's library release `{tag}` ({ZAYIT_REPO}) ships something this engine does not support:\n\n- "
             + "\n- ".join(problems))]


def main():
    dry = "--dry-run" in sys.argv
    root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    with open(os.path.join(root, "semantic", "supported-models.json"), encoding="utf-8") as f:
        sup = json.load(f)
    findings, unreachable = [], []
    for name, check in (("otzaria", check_otzaria), ("pardes", check_pardes), ("zayit", check_zayit)):
        try:
            got = check(sup)
            print(f"{name}: {len(got)} unsupported")
            findings += got
        except (NetworkError, subprocess.CalledProcessError) as e:  # a network failure fails the run, no issue
            print(f"{name}: could not reach the source: {e}")
            unreachable.append(name)
        except (KeyError, TypeError, ValueError, AttributeError) as e:  # its data changed shape: worth an issue
            print(f"{name}: unexpected data: {e!r}")
            findings.append((f"Model watcher can't read {name}'s data",
                             f"The model watcher could not read {name}'s published data: `{e!r}`. "
                             "Its publishing format may have changed."))
    if dry:
        for title, body in findings:
            print(f"\n## {title}\n{body}")
        if unreachable:
            sys.exit(f"could not reach: {', '.join(unreachable)}")
        return
    repo = os.environ["GITHUB_REPOSITORY"]
    subprocess.run(["gh", "label", "create", ISSUE_LABEL, "-R", repo, "--color", "d93f0b", "--force",
                    "--description", "A source published a model this engine does not support"], check=False)
    existing = gh_json("issue", "list", "-R", repo, "--label", ISSUE_LABEL, "--state", "all",
                       "--limit", "500", "--json", "title") or []
    seen = {i["title"] for i in existing}
    for title, body in findings:
        full = f"Unsupported: {title}"
        if full in seen:
            print(f"already reported: {full}")
            continue
        body += "\n\nAdd support in the engine, then add it to `semantic/supported-models.json`."
        subprocess.run(["gh", "issue", "create", "-R", repo, "--title", full, "--body", body, "--label", ISSUE_LABEL], check=True)
        print(f"opened: {full}")
    if unreachable:
        sys.exit(f"could not reach: {', '.join(unreachable)}")


if __name__ == "__main__":
    main()
