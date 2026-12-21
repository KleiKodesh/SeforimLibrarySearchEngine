# Embeds N random lines of a SeforimLibrary seforim.db with Pardes's open model
# (pardes-clean-1 + tokenizer + ONNX, mean pooled, normalized) -> emb.bin:
# u32 n, u32 dims, then per line i64 line_id + f32[dims]. Prints no text.
import sys, re, sqlite3, random, struct, html
import numpy as np, onnxruntime as ort
from tokenizers import Tokenizer
db, model_dir, out, n = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
TAG = re.compile(r"<[^>]*>")
ENT = re.compile(r"&(#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6}|amp|lt|gt|quot|apos|nbsp);")
SP = re.compile("[\t\n\x0b\f\r \x85\xa0  -     　﻿]+")
NAMED = {"amp": "&", "lt": "<", "gt": ">", "quot": '"', "apos": "'", "nbsp": " "}
def ent(m):
    g = m.group(1)
    if g[0] != "#": return NAMED[g]
    c = int(g[2:], 16) if g[1] in "xX" else int(g[1:])
    if c > 0x10FFFF or 0xD800 <= c <= 0xDFFF or c == 0: return m.group(0)
    return chr(c)
def clean(t):
    s = TAG.sub(" ", t); s = ENT.sub(ent, s) if "&" in s else s
    s = s.replace("״", '"').replace("׳", "'")
    return SP.sub(" ", s).strip(" ")
tok = Tokenizer.from_file(model_dir + "/tokenizer.json")
tok.enable_truncation(512)
sess = ort.InferenceSession(model_dir + "/model.int8.onnx", providers=["CPUExecutionProvider"])
outs = [o.name for o in sess.get_outputs()]
oname = "sentence_embedding" if "sentence_embedding" in outs else outs[0]
con = sqlite3.connect(db)
cols = [r[1] for r in con.execute("PRAGMA table_info(line)")]
print("line columns:", cols)
mx = con.execute("SELECT max(id) FROM line").fetchone()[0]
random.seed(7); rows = []
while len(rows) < n:
    i = random.randint(1, mx)
    r = con.execute("SELECT id, content FROM line WHERE id=?", (i,)).fetchone()
    if r and r[1] and len(clean(r[1])) >= 20: rows.append((r[0], clean(r[1])))
with open(out, "wb") as f:
    f.write(struct.pack("<II", n, 384))
    for lid, text in rows:
        e = tok.encode(text)
        ids = np.array([e.ids], dtype=np.int64); mask = np.array([e.attention_mask], dtype=np.int64)
        v = sess.run([oname], {"input_ids": ids, "attention_mask": mask})[0][0].astype(np.float32)
        f.write(struct.pack("<q", lid)); f.write(v.tobytes())
print("wrote", n, "output", oname, "max id", mx)
