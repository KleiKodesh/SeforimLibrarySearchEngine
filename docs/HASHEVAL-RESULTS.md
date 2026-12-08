# hasheval results: exact scan vs compact sign-hash IVF

Run: https://github.com/KleiKodesh/SeforimLibrarySearchEngine/actions/runs/48073569391 (2026-12-08, success; source of truth = the `eval` job log).

Setup: windows-latest runner, 4 cores, 2 search threads (Otzaria's default). Vector set `vectors-qa491-windows-v38-20261112163847` (rot192-i8i4 `.oxv`, kind base, 10,196,899 slots), seforim.db `v38-20261112163847`, query model `model-meivin-qa491-int8-v1`. 200 random lines, each as a short query (first 5 words) and a full-line query = 400 queries. Compact = 256-bit sign hashes, IVF k 4096, float query scored asymmetrically through per-byte lookup tables.

Cold = unbuffered reads (`FILE_FLAG_NO_BUFFERING`): exact = read the whole oxv (0.11 min) + warm scan; compact = probed clusters only (centroids and directory in memory). 1-thread column: first 20 queries. Compact nprobe-all cold: first 20 queries of each kind.

## Short queries (first 5 words), 200 queries

| method | recall@10 | recall@100 | own rank 1 | own in top10 | own in top100 | warm mean | warm p95 | 1-thread mean | 1-thread p95 | cold mean | cold p95 | MB read/query |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| exact scan (oxv) | 1.000 | 1.000 | 11.8% | 18.8% | 28.8% | 112.4 ms | 140.0 ms | 188.0 ms | 197.7 ms | 0.11 min | 0.11 min | 2017.2 |
| compact nprobe 16 | 0.442 | 0.436 | 11.2% | 17.1% | 20.6% | 1.0 ms | 1.2 ms | 1.1 ms | 1.4 ms | 6.8 ms | 9.0 ms | 1.4 |
| compact nprobe 32 | 0.483 | 0.478 | 10.6% | 16.5% | 20.6% | 1.3 ms | 1.8 ms | 1.8 ms | 2.4 ms | 13.4 ms | 17.5 ms | 2.8 |
| compact nprobe 64 | 0.512 | 0.509 | 11.2% | 17.6% | 22.9% | 2.1 ms | 2.9 ms | 3.2 ms | 4.1 ms | 26.5 ms | 32.2 ms | 5.4 |
| compact nprobe 128 | 0.530 | 0.530 | 11.2% | 17.6% | 22.9% | 3.7 ms | 5.2 ms | 6.0 ms | 6.9 ms | 49.7 ms | 58.5 ms | 10.6 |
| compact nprobe 256 | 0.536 | 0.541 | 11.2% | 17.6% | 24.1% | 6.7 ms | 9.7 ms | 11.4 ms | 12.6 ms | 99.4 ms | 107.6 ms | 20.7 |
| compact nprobe 4096 (all) | 0.543 | 0.549 | 11.2% | 18.2% | 25.9% | 105.5 ms | 120.9 ms | 192.6 ms | 199.6 ms | 0.03 min | 0.03 min | 358.0 |

## Full-line queries, 200 queries

| method | recall@10 | recall@100 | own rank 1 | own in top10 | own in top100 | warm mean | warm p95 | 1-thread mean | 1-thread p95 | cold mean | cold p95 | MB read/query |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| exact scan (oxv) | 1.000 | 1.000 | 87.1% | 87.6% | 87.6% | 110.9 ms | 141.0 ms | 188.0 ms | 197.7 ms | 0.11 min | 0.11 min | 2017.2 |
| compact nprobe 16 | 0.541 | 0.504 | 85.3% | 86.5% | 86.5% | 0.9 ms | 1.1 ms | 1.1 ms | 1.4 ms | 6.9 ms | 8.8 ms | 1.5 |
| compact nprobe 32 | 0.570 | 0.533 | 86.5% | 87.6% | 87.6% | 1.4 ms | 1.9 ms | 1.9 ms | 2.4 ms | 13.5 ms | 18.3 ms | 3.0 |
| compact nprobe 64 | 0.588 | 0.551 | 86.5% | 87.6% | 87.6% | 2.2 ms | 2.9 ms | 3.4 ms | 4.3 ms | 25.9 ms | 31.1 ms | 5.9 |
| compact nprobe 128 | 0.594 | 0.563 | 86.5% | 87.6% | 87.6% | 3.9 ms | 5.4 ms | 6.4 ms | 7.8 ms | 51.9 ms | 59.2 ms | 11.5 |
| compact nprobe 256 | 0.597 | 0.570 | 86.5% | 87.6% | 87.6% | 6.9 ms | 9.0 ms | 12.1 ms | 14.4 ms | 99.7 ms | 109.4 ms | 22.3 |
| compact nprobe 4096 (all) | 0.597 | 0.575 | 86.5% | 87.6% | 87.6% | 106.3 ms | 122.9 ms | 192.4 ms | 199.7 ms | 0.03 min | 0.03 min | 358.0 |

Own-line percentages are over the 170 of 200 query lines whose own slot was found in the set (slot book + hint = line's book + lineIndex).

## Sizes, build, memory

- Current set (oxv): 2017.2 MB. Compact file (`compact.shx`): 358.2 MB (17.8%).
- Hash build: 4.66 min total = decode + sign 4.06 min, k-means (k 4096, sample 200,000, 10 iterations) 0.12 min, assign all 0.45 min, write 339 ms. Cluster sizes: min 4, median ~2017, max 8972.
- Peak working set: build step (exact scan + build) 2037 MB; search step (compact sweep) 365 MB.
- Compact file paged in warm: 114 ms.

## Side by side, top 10 (exact vs compact nprobe 64)

Slot ids; `*` = also in the other list's top 10.

| query line | kind | overlap | own slot(s) | own rank exact / compact |
|---|---|---|---|---|
| 8177005 | short | 5/10 | 7805894 | not in top 10 / not in top 10 |
| 364789 | short | 2/10 | 3686421, 3686422 | not in top 10 / not in top 10 |
| 8541794 | short | 1/10 | 8216370 | not in top 10 / not in top 10 |
| 8177005 | full | 4/10 | 7805894 | 1 / 1 |
| 364789 | full | 5/10 | 3686421, 3686422 | 1 / 1 |

- Short 8177005: exact `6607785 *6040790 *9888463 *6149116 *9888494 *6149113 9412765 3738780 775723 6040868`; compact `7283984 3738973 *6040790 *6149113 6149087 6608846 *9888463 *6149116 7553441 *9888494`.
- Short 364789: exact `4657688 *9328464 10017666 2171955 7736856 5421729 9882528 7522056 8710280 *1032712`; compact `*9328464 *1032712 9047308 5259188 7250131 5324 2032384 84812 2669458 6738523`.
- Short 8541794: exact `*5284310 3591888 3058326 7228251 3591914 2863066 3591887 5287887 387371 2852302`; compact `6184262 2981088 *5284310 8626512 3909658 7428320 3909659 3076762 706444 2893838`.
- Full 8177005: exact `*7805894 *8004138 *8004137 7007866 *3967201 8752006 5552786 4846437 837310 3464893`; compact `*7805894 *8004137 *8004138 *3967201 9524757 7084651 9833239 881877 3008765 4771067`.
- Full 364789: exact `*3686421 *3682887 3683152 1561850 3691464 *3686583 *3719398 3683339 *3687163 3721796`; compact `*3686421 *3687163 3678655 *3686583 3679148 3691407 *3682887 5538388 5329431 *3719398`.

## Findings

- Compact is ~50x faster warm (2.1 ms vs 112 ms at nprobe 64) and reads ~5 MB per query instead of 2 GB cold, but recall vs exact is only 0.51-0.59 at nprobe 64 and stops at 0.54-0.60 even scanning all 4096 clusters: the loss comes from the 256-bit sign hash itself, not from IVF probing.
- Finding the query's own line (full-line queries) is nearly unchanged: 86.5% vs 87.1% rank 1 from nprobe 32 on. Short queries lose a little (own in top100 22.9% vs 28.8% at nprobe 64).

## Approximated / not measured

- `docs/SEMANTIC-HASH-PLAN.md` referenced by the workflow is not in the repo.
- 30 of 200 query lines have no matching slot in the set (own-line stats over 170).
- 1-thread and nprobe-all cold columns use 20 queries each, not 200.
- Exact cold = one measured whole-file read + warm scan, not per-query cold reads.
- One build log line prints the oxv as 2377 MB, elsewhere 2017.2 MB; not reconciled.
- Reranking the compact candidates with the full vectors was not measured.

## Commits

- 8309b64 hasheval: CI prototype measurement (earlier)
- 63f4c3f hash_eval: aligned unbuffered reads fix (earlier)
- This file. No fixes needed in this session: run 48073569391 succeeded.
