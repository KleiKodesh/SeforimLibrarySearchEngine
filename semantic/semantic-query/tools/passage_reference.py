"""Reference passage vectors from a model's published contract, independent of the engine: Python ONNX Runtime
and the HF tokenizers package, one text per run, padding off, truncation on the right.

  passage_reference.py meivin <model folder> <passages.txt> <out.jsonl>
      Otzaria's INFERENCE_CONTRACT.json (Meivin QA491): passage_prefix + trimmed text, passage_max_tokens,
      document_graph, output sentence_embedding (L2 in the graph; normalized again here, as Otzaria does).
  passage_reference.py daas <model folder> <passages.txt> <out.jsonl>
      Daas v2: the published cleaner of query_encoder.py (imported from the model folder), no prefix, model.json
      max_tokens, model.onnx (otzaria_search_engine embeds Daas passages with its query graph, text version 3).

Writes the compare_embeds.py format: {"query": text, "ids": [...], "vector": [...]} per line.
"""
import importlib.util
import json
import os
import sys

import numpy as np
import onnxruntime as ort
from tokenizers import Tokenizer


def main():
    kind, folder, texts_path, out_path = sys.argv[1:5]
    texts = [t.strip() for t in open(texts_path, encoding="utf-8") if t.strip()]
    if kind == "meivin":
        c = json.load(open(os.path.join(folder, "INFERENCE_CONTRACT.json"), encoding="utf-8"))
        prefix, cap, graph, clean = c["passage_prefix"], c["passage_max_tokens"], c["document_graph"], None
    elif kind == "daas":
        m = json.load(open(os.path.join(folder, "model.json"), encoding="utf-8"))
        spec = importlib.util.spec_from_file_location("daas_query_encoder", os.path.join(folder, "query_encoder.py"))
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        prefix, cap, graph, clean = "", m["max_tokens"], "model.onnx", mod.clean
    else:
        sys.exit(f"kind {kind}: meivin or daas")
    tok = Tokenizer.from_file(os.path.join(folder, "tokenizer.json"))
    tok.no_padding()
    tok.enable_truncation(max_length=cap, direction="right")
    opts = ort.SessionOptions()
    opts.intra_op_num_threads, opts.inter_op_num_threads = 4, 1
    sess = ort.InferenceSession(os.path.join(folder, graph), sess_options=opts, providers=["CPUExecutionProvider"])
    names = [i.name for i in sess.get_inputs()]
    with open(out_path, "w", encoding="utf-8") as out:
        for t in texts:
            body = clean(t) if clean else t
            text = prefix + body.strip() if prefix else body
            ids = tok.encode(text, add_special_tokens=True).ids
            feed = {}
            for n in names:
                if n == "input_ids":
                    feed[n] = np.asarray([ids], dtype=np.int64)
                elif n == "attention_mask":
                    feed[n] = np.ones((1, len(ids)), dtype=np.int64)
                else:
                    feed[n] = np.zeros((1, len(ids)), dtype=np.int64)
            v = sess.run(None, feed)[0][0].astype(np.float32)
            v = v / np.linalg.norm(v)
            out.write(json.dumps({"query": t, "ids": ids, "vector": v.tolist()}) + "\n")
    print(f"{kind}: {len(texts)} passages, cap {cap}, graph {graph}")


if __name__ == "__main__":
    main()
