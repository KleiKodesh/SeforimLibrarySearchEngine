"""Small helpers for the query-model parity workflow (semantic-query-parity.yml).

  pardes_model.py fetch <url> <out dir>   streams Pardes's pack (.tar.zst) and keeps only pardes-model/
  pardes_model.py fetch-all <url> <out dir>  streams the whole pack (pardes-model/ and pardes.vec.lucene/; semantic-live.yml)
  pardes_model.py ref <queries.txt> <token-ids.txt> <vectors.f32> <out.jsonl>
                                           Pardes's published reference as an embed dump (query, ids, vector)
"""
import json
import struct
import sys
import tarfile
import urllib.request


def fetch(url, out, everything=False):
    import zstandard  # pip install zstandard

    req = urllib.request.Request(url, headers={"User-Agent": "semantic-query-parity"})
    kept = 0
    with urllib.request.urlopen(req, timeout=600) as r:
        stream = zstandard.ZstdDecompressor().stream_reader(r)
        with tarfile.open(fileobj=stream, mode="r|") as tar:
            for m in tar:
                name = m.name.lstrip("./")
                if everything or name.startswith("pardes-model/") or name == "pardes-model":
                    tar.extract(m, out, filter="data")
                    kept += 1
                elif kept and not name.startswith("pardes-model"):
                    pass  # the vector index follows; keep reading only if the model may come later
    print(f"{kept} entries {'of the pack' if everything else 'of pardes-model'} extracted")
    if not kept:
        sys.exit("no pardes-model in the pack")


def ref(queries, ids_file, vectors_file, out):
    qs = [q.strip() for q in open(queries, encoding="utf-8") if q.strip()]
    ids = [[int(t) for t in line.split()] for line in open(ids_file, encoding="utf-8") if line.strip()]
    raw = open(vectors_file, "rb").read()
    floats = struct.unpack(f"<{len(raw) // 4}f", raw)
    dim = len(floats) // len(qs)
    if len(ids) != len(qs) or dim * len(qs) != len(floats):
        sys.exit(f"{len(qs)} queries, {len(ids)} id lines, {len(floats)} floats")
    with open(out, "w", encoding="utf-8") as f:
        for i, q in enumerate(qs):
            f.write(json.dumps({"query": q, "ids": ids[i], "vector": list(floats[i * dim:(i + 1) * dim])}, ensure_ascii=False) + "\n")
    print(f"{len(qs)} reference queries, {dim} dimensions")


if __name__ == "__main__":
    {"fetch": fetch, "fetch-all": lambda url, out: fetch(url, out, True), "ref": ref}[sys.argv[1]](*sys.argv[2:])
