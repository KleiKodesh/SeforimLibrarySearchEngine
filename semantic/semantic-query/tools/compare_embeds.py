"""Compares two embed dumps (JSON lines: query, ids, vector): token ids exactly, vectors by max abs difference
and cosine. Prints counts only (no query text). Exit 1 on any id mismatch or a vector over the tolerance.
Usage: compare_embeds.py <a.jsonl|a.json> <b.jsonl|b.json> [tolerance=1e-4 | cos:<min cosine>]
       compare_embeds.py queries <ref.json> <out.txt>   (the reference's queries, one per line)"""
import json
import math
import sys


def load(p):
    if p.endswith(".json"):  # a reference list (daas_reference.py)
        return json.load(open(p, encoding="utf-8"))
    return [json.loads(line) for line in open(p, encoding="utf-8") if line.strip()]


if sys.argv[1] == "queries":
    with open(sys.argv[3], "w", encoding="utf-8") as f:
        f.write("\n".join(x["query"] for x in load(sys.argv[2])) + "\n")
    sys.exit(0)
a, b = load(sys.argv[1]), load(sys.argv[2])
# a tolerance "cos:<min>" checks the cosine instead (a reference made on other CPU kernels, e.g. Pardes's)
arg = sys.argv[3] if len(sys.argv) > 3 else "1e-4"
min_cos = float(arg[4:]) if arg.startswith("cos:") else None
tol = float("inf") if min_cos is not None else float(arg)
if len(a) != len(b):
    sys.exit(f"query counts differ: {len(a)} vs {len(b)}")
id_bad, vec_bad, worst, worst_cos = [], [], 0.0, 1.0
for i, (x, y) in enumerate(zip(a, b)):
    if x["query"] != y["query"]:
        sys.exit(f"query {i}: different query text")
    if x["ids"] != y["ids"]:
        first = next((k for k, (p, q) in enumerate(zip(x["ids"], y["ids"])) if p != q), min(len(x["ids"]), len(y["ids"])))
        id_bad.append((i, len(x["ids"]), len(y["ids"]), first))
    va, vb = x["vector"], y["vector"]
    if len(va) != len(vb):
        vec_bad.append((i, f"dims {len(va)} vs {len(vb)}"))
        continue
    d = max(abs(p - q) for p, q in zip(va, vb))
    dot = sum(p * q for p, q in zip(va, vb))
    na = math.sqrt(sum(p * p for p in va)) or 1.0
    nb = math.sqrt(sum(q * q for q in vb)) or 1.0
    cos = dot / (na * nb)
    worst, worst_cos = max(worst, d), min(worst_cos, cos)
    if d > tol or (min_cos is not None and cos < min_cos):
        vec_bad.append((i, f"max diff {d:.3g}, cosine {cos:.6f}"))
print(f"{len(a)} queries: ids differ in {len(id_bad)}, vectors over {arg} in {len(vec_bad)}; "
      f"worst max diff {worst:.3g}, worst cosine {worst_cos:.7f}")
for i, la, lb, k in id_bad[:10]:
    print(f"  ids, query #{i}: lengths {la} / {lb}, first difference at token {k}")
for i, why in vec_bad[:10]:
    print(f"  vector, query #{i}: {why}")
sys.exit(1 if id_bad or vec_bad else 0)
