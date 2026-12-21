# Lucene / Pardes reference for `seforim-vectors::lucene`

Checks that `LuceneVectorSet::search_knn` returns exactly what Pardes's dense search
(`IndependentSemanticSearch.search`, no seeds) returns on Lucene 10.5.2.

1. `python -I embed_lines.py <seforim.db> <pardes-model dir> emb.bin 200` (pip: onnxruntime, tokenizers):
   embeds random lines with Pardes's model; no text is printed.
2. `javac -cp lucene-core-10.5.2.jar Ref.java` then
   `java --add-modules jdk.incubator.vector -cp lucene-core-10.5.2.jar:. Ref <pardes.vec.lucene> emb.bin 50 ref.txt`.
3. `SEFORIM_LUCENE_TEST_DIR=<pardes.vec.lucene> SEFORIM_LUCENE_PROBE=emb.bin SEFORIM_LUCENE_REF=ref.txt cargo test --release -p seforim-vectors --lib lucene -- --nocapture`.

Result on pack 8 (2026-12-08, 4 vCPU): 200 / 200 result lists identical (ids and score bits; ~4 ms median unfiltered, 14-50 ms with a book filter),
modes: all fields, base field only, a large book filter (1/3 of books), a small one (20 books).
