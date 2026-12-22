# Result parity with Otzaria otzaria_search_engine 7.6.2 (e5b040a)

Commit d8af7fcd09, run 51166749415, index ours-marks, first page 50 rows. Cases: 163; 128 equal, 10 entity rule (intended), 6 line regex over inline notes, 6 relevance order: tie order (intended), 5 Otzaria bug, 3 expansion cap (intended), 2 divine names (intentional), 1 Otzaria truncated, 1 entity rule (intended) + not pinned, 1 deliberate deviation.

| case | Otzaria args | Otzaria | ours | ours real books | books differing | first page | class | reason |
|---|---|---:|---:|---:|---:|---|---|---|
| type:single-common | --mode exact אמר | 823210 | 823211 | 823211 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; every other line equal |
| type:single-medium | --mode exact יצחק | 120855 | 120855 | 120855 | 0 | same | equal | same count, books and first page |
| type:single-rare | --mode exact זרזיר | 284 | 284 | 284 | 0 | same | equal | same count, books and first page |
| type:and-common | --mode advanced --scope paragraph אמר רבי | 156191 | 156191 | 156191 | 0 | same | equal | same count, books and first page |
| type:and-medium | --mode advanced --scope paragraph אברהם יצחק | 24747 | 24747 | 24747 | 0 | same | equal | same count, books and first page |
| type:and-rare | --mode advanced --scope paragraph זרזיר עורב | 162 | 162 | 162 | 0 | same | equal | same count, books and first page |
| type:phrase-common | --mode exact אמר רבי | 67652 | 67652 | 67652 | 0 | same | equal | same count, books and first page |
| type:phrase-medium | --mode exact אברהם יצחק | 5069 | 5069 | 5069 | 0 | same | equal | same count, books and first page |
| type:phrase-rare | --mode exact זרזיר מתנים | 65 | 65 | 65 | 0 | same | equal | same count, books and first page |
| type:dist-ordered-common | --mode advanced --distance 3 אמר רבי | 80515 | 80515 | 80515 | 0 | same | equal | same count, books and first page |
| type:dist-ordered-medium | --mode advanced --distance 3 אברהם יצחק | 10839 | 10839 | 10839 | 0 | same | equal | same count, books and first page |
| type:dist-ordered-rare | --mode advanced --distance 3 זרזיר מתנים | 66 | 66 | 66 | 0 | same | equal | same count, books and first page |
| type:dist-any-common | --mode advanced --distance 3 --any-order אמר רבי | 94377 | 94377 | 94377 | 0 | same | equal | same count, books and first page |
| type:dist-any-medium | --mode advanced --distance 3 --any-order אברהם יצחק | 12997 | 12997 | 12997 | 0 | same | equal | same count, books and first page |
| type:dist-any-rare | --mode advanced --distance 3 --any-order זרזיר מתנים | 66 | 66 | 66 | 0 | same | equal | same count, books and first page |
| type:prefix-common | --mode advanced --options סיומות אמר | 1262035 | 1262036 | 1262036 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; the only differing book (Otzaria lists at most 1,000,000 lines, so the line list is partial). The advanced suffix window is Otzaria's since d8af7fc (7 / 6 / 5 letters after a root of 1 / 2 / 3+) |
| type:prefix-medium | --mode advanced --options סיומות יצחק | 121311 | 121311 | 121311 | 0 | same | equal | same count, books and first page |
| type:prefix-rare | --mode advanced --options סיומות זרזיר | 293 | 293 | 293 | 0 | same | equal | same count, books and first page |
| type:suffix-common | --mode advanced --options קידומות אמר | 1694133 | 1694134 | 1694134 | 1 | same | Otzaria bug | one line holds a bare `&` with a `;` later in the line: Otzaria's entity rule `&[^;]+;` deletes every word up to it (Otzaria bug, as with 5babbce): line 10431629 (book 8042, `lift & cut) ... ;`, the word במאמר deleted), checked against Otzaria 7.6.2's indexing path; every other line equal. The advanced prefix window is Otzaria's since d8af7fc (5 / 4 / 3 letters before a root of 1 / 2 / 3+): was +1,555 lines |
| type:suffix-medium | --mode advanced --options קידומות יצחק | 129360 | 129360 | 129360 | 0 | same | equal | same count, books and first page |
| type:suffix-rare | --mode advanced --options קידומות זרזיר | 439 | 439 | 439 | 0 | same | equal | same count, books and first page |
| type:infix-common | --mode advanced --options חלק ממילה אמר | 2200107 | 2183656 | 2183656 | 2458 | same | expansion cap (intended) | our walk hit its expansion cap (truncated=true); with Otzaria's cap of 50,000 forms (type:infix-cap50k-common) ours equals Otzaria but for the bare-`&` line |
| type:infix-medium | --mode advanced --options חלק ממילה יצחק | 129855 | 129855 | 129855 | 0 | same | equal | same count, books and first page |
| type:infix-rare | --mode advanced --options חלק ממילה זרזיר | 452 | 452 | 452 | 0 | same | equal | same count, books and first page |
| type:infix-cap50k-common | --mode advanced --options חלק ממילה אמר | 2200107 | 2200108 | 2200108 | 1 | same | Otzaria bug | one line holds a bare `&` with a `;` later in the line: Otzaria's entity rule `&[^;]+;` deletes every word up to it (Otzaria bug, as with 5babbce): line 10431629 (book 8042, `lift & cut) ... ;`, the word במאמר deleted), checked against Otzaria 7.6.2's indexing path; every other line equal |
| type:infix-cap50k-medium | --mode advanced --options חלק ממילה יצחק | 129855 | 129855 | 129855 | 0 | same | equal | same count, books and first page |
| type:infix-cap50k-rare | --mode advanced --options חלק ממילה זרזיר | 452 | 452 | 452 | 0 | same | equal | same count, books and first page |
| type:typo-partial-common | --mode advanced --options שגיאות כתיב,חלק ממילה אמר | 2242125 | 2180359 | 2180359 | 4088 | same | expansion cap (intended) | our walk hit its expansion cap (truncated=true: the fewest-change forms are kept, CONTRIBUTING / ENGINE-REFERENCE appendix G); Otzaria expands every form (the typo edits, each with 2-3 letters on each side): the per-book counts differ by forms past our cap (typo-partial-medium, uncapped, is notes only since 71643d4) |
| type:typo-partial-medium | --mode advanced --options שגיאות כתיב,חלק ממילה יצחק | 157807 | 157807 | 157807 | 0 | same | equal | same count, books and first page |
| type:typo-partial-rare | --mode advanced --options שגיאות כתיב,חלק ממילה זרזיר | 1081 | 1081 | 1081 | 0 | same | equal | same count, books and first page |
| type:fuzzy1-common | --mode fuzzy --distance 1 תורה | 713134 | 713134 | 713134 | 0 | same | equal | same count, books and first page |
| type:fuzzy1-medium | --mode fuzzy --distance 1 יצחק | 140101 | 140101 | 140101 | 0 | same | equal | same count, books and first page |
| type:fuzzy1-rare | --mode fuzzy --distance 1 זרזיר | 561 | 561 | 561 | 0 | same | equal | same count, books and first page |
| type:fuzzy2-common | --mode fuzzy --distance 2 תורה | 3278302 | 3065270 | 3065270 | 5864 | row 1 (48/50 common) | expansion cap (intended) | our walk hit its expansion cap (truncated=true: the fewest-change forms are kept, CONTRIBUTING / ENGINE-REFERENCE appendix G); Otzaria expands every form: the first page differs by forms past our cap |
| type:fuzzy2-medium | --mode fuzzy --distance 2 יצחק | 806020 | 806020 | 806020 | 0 | same | equal | same count, books and first page |
| type:fuzzy2-rare | --mode fuzzy --distance 2 זרזיר | 162500 | 162500 | 162500 | 0 | same | equal | same count, books and first page |
| type:nikud-free-common | --mode exact אָמַר | 823210 | 823211 | 823211 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; every other line equal |
| type:nikud-free-medium | --mode exact יִצְחָק | 120855 | 120855 | 120855 | 0 | same | equal | same count, books and first page |
| type:nikud-free-rare | --mode exact זַרְזִיר | 284 | 284 | 284 | 0 | same | equal | same count, books and first page |
| type:nikud-req-common | --mode advanced --options ניקוד אָמַר | 76091 | 76091 | 76091 | 0 | same | equal | same count, books and first page |
| type:nikud-req-medium | --mode advanced --options ניקוד יִצְחָק | 10253 | 10253 | 10253 | 0 | same | equal | same count, books and first page |
| type:nikud-req-rare | --mode advanced --options ניקוד זַרְזִיר | 32 | 32 | 32 | 0 | same | equal | same count, books and first page |
| type:grammar-common | --mode advanced --options קידומות דקדוקיות,סיומות דקדוקיות תורה | 642327 | 642327 | 642327 | 0 | same | equal | same count, books and first page |
| type:grammar-medium | --mode advanced --options קידומות דקדוקיות,סיומות דקדוקיות יצחק | 129795 | 129795 | 129795 | 0 | same | equal | same count, books and first page |
| type:grammar-rare | --mode advanced --options קידומות דקדוקיות,סיומות דקדוקיות זרזיר | 446 | 446 | 446 | 0 | same | equal | same count, books and first page |
| type:ktiv-common | --mode advanced --options כתיב מלא/חסר תורה | 256774 | 256774 | 256774 | 0 | same | equal | same count, books and first page |
| type:ktiv-medium | --mode advanced --options כתיב מלא/חסר יצחק | 120891 | 120891 | 120891 | 0 | same | equal | same count, books and first page |
| type:ktiv-rare | --mode advanced --options כתיב מלא/חסר זרזיר | 293 | 293 | 293 | 0 | same | equal | same count, books and first page |
| type:negative-common | --mode advanced --exclude רבי אמר | 667019 | 667020 | 667020 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; every other line equal |
| type:negative-medium | --mode advanced --exclude אברהם יצחק | 96107 | 96108 | 96108 | 1 | same | Otzaria truncated | one line (1746294, no footnotes): Otzaria reports truncated=true for this query (its expansion stopped), ours does not; the line holds the word's only matching form in the same token on both sides. Otzaria's exact cap not pinned |
| type:negative-rare | --mode advanced --exclude עורב זרזיר | 122 | 122 | 122 | 0 | same | equal | same count, books and first page |
| type:regex-common | --mode regex /אמר.?/ | 1097750 | 1097751 | 1097751 | 1 | - | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; the only differing book |
| type:regex-medium | --mode regex /יצח.?/ | 120922 | 120922 | 120922 | 0 | - | equal | same count, books and first page |
| type:regex-rare | --mode regex /זרזי.?/ | 394 | 394 | 394 | 0 | - | equal | same count, books and first page |
| type:regex-line-common | --mode regex /^אמר רבי/ | 14885 | 14933 | 14933 | 22 | - | line regex over inline notes | Otzaria matches a line regex over the line with its notes put back inline (LineView / LinePlan::is_match over the rehydrated text); ours over the indexed line of parts (the line, then its footnote domains): a pattern that runs from the line into a note, or over a marker, differs. Every differing line reproduced exactly with Otzaria's rehydrated text (e.g. 7005288, 1345214, 616388, 9659244, 10559473, 9960009, 9534528); not matched: it would need the inline text per request |
| type:regex-line-medium | --mode regex /משה[ ,]+ואהרן/ | 6427 | 6427 | 6427 | 0 | - | equal | same count, books and first page |
| type:regex-line-rare | --mode regex /^זרזיר/ | 35 | 35 | 35 | 0 | - | equal | same count, books and first page |
| type:regex-line-scan | --mode regex /^.{3} .{3}$/ | 18053 | 18053 | 18053 | 0 | - | equal | same count, books and first page |
| type:regex-line-alt | --mode regex /^(אמר/תני) רבי/ | 15268 | 15318 | 15318 | 24 | - | line regex over inline notes | Otzaria matches a line regex over the line with its notes put back inline (LineView / LinePlan::is_match over the rehydrated text); ours over the indexed line of parts (the line, then its footnote domains): a pattern that runs from the line into a note, or over a marker, differs. Every differing line reproduced exactly with Otzaria's rehydrated text (e.g. 7005288, 1345214, 616388, 9659244, 10559473, 9960009, 9534528); not matched: it would need the inline text per request |
| type:regex-line-gap | --mode regex /אמר רבי .{0,20} משום/ | 1807 | 1809 | 1809 | 2 | - | line regex over inline notes | Otzaria matches a line regex over the line with its notes put back inline (LineView / LinePlan::is_match over the rehydrated text); ours over the indexed line of parts (the line, then its footnote domains): a pattern that runs from the line into a note, or over a marker, differs. Every differing line reproduced exactly with Otzaria's rehydrated text (e.g. 7005288, 1345214, 616388, 9659244, 10559473, 9960009, 9534528); not matched: it would need the inline text per request |
| type:regex-line-words | --mode regex /אמר\s+\S+\s+רבי/ | 9894 | 9901 | 9901 | 7 | - | line regex over inline notes | Otzaria matches a line regex over the line with its notes put back inline (LineView / LinePlan::is_match over the rehydrated text); ours over the indexed line of parts (the line, then its footnote domains): a pattern that runs from the line into a note, or over a marker, differs. Every differing line reproduced exactly with Otzaria's rehydrated text (e.g. 7005288, 1345214, 616388, 9659244, 10559473, 9960009, 9534528); not matched: it would need the inline text per request |
| type:regex-line-partial | --mode regex /^רבי יוחנ\w* אמר/ | 505 | 506 | 506 | 1 | - | line regex over inline notes | Otzaria matches a line regex over the line with its notes put back inline (LineView / LinePlan::is_match over the rehydrated text); ours over the indexed line of parts (the line, then its footnote domains): a pattern that runs from the line into a note, or over a marker, differs. Every differing line reproduced exactly with Otzaria's rehydrated text (e.g. 7005288, 1345214, 616388, 9659244, 10559473, 9960009, 9534528); not matched: it would need the inline text per request |
| type:regex-line-end | --mode regex /אמר לו$/ | 3 | 3 | 3 | 0 | - | equal | same count, books and first page |
| type:regex-line-class | --mode regex /^[וש]אמר רב/ | 1315 | 1316 | 1316 | 1 | - | line regex over inline notes | Otzaria matches a line regex over the line with its notes put back inline (LineView / LinePlan::is_match over the rehydrated text); ours over the indexed line of parts (the line, then its footnote domains): a pattern that runs from the line into a note, or over a marker, differs. Every differing line reproduced exactly with Otzaria's rehydrated text (e.g. 7005288, 1345214, 616388, 9659244, 10559473, 9960009, 9534528); not matched: it would need the inline text per request |
| type:cross-line-common | --mode advanced --distance 0 אמר רבי | 67652 | 67652 | 67652 | 0 | same | equal | same count, books and first page |
| type:cross-line-medium | --mode advanced --distance 0 אברהם יצחק | 5069 | 5069 | 5069 | 0 | same | equal | same count, books and first page |
| type:cross-line-rare | --mode advanced --distance 0 זרזיר מתנים | 65 | 65 | 65 | 0 | same | equal | same count, books and first page |
| type:same-section-common | --mode advanced --scope section אמר רבי | 474978 | 474979 | 474979 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; every other line equal |
| type:same-section-medium | --mode advanced --scope section אברהם יצחק | 78586 | 78586 | 78586 | 0 | same | equal | same count, books and first page |
| type:same-section-rare | --mode advanced --scope section זרזיר עורב | 272 | 272 | 272 | 0 | same | equal | same count, books and first page |
| type:books50-common | --mode exact --books top:50 אמר | 143150 | 143150 | 143150 | 0 | same | equal | same count, books and first page |
| type:books50-medium | --mode exact --books top:50 יצחק | 31099 | 31099 | 31099 | 0 | same | equal | same count, books and first page |
| type:books50-rare | --mode exact --books top:50 זרזיר | 42 | 42 | 42 | 0 | same | equal | same count, books and first page |
| type:books1-common | --mode exact --books top:1 אמר | 3428 | 3428 | 3428 | 0 | same | equal | same count, books and first page |
| type:relevance-common | --mode exact --order relevance אמר | 823210 | 823211 | 823211 | 1 | row 0 (0/50 common) | relevance order: tie order (intended) | hits: one line differs (entity rule, line 7963799). By default ours ranks a plain word by Otzaria's match tiers, then base books first (issue #6, user decision), then catalog. With the option otzaria_relevance (bd5e1b5) the scores follow Otzaria 7.6.2's rule; lines of equal score stay in catalog order, while Otzaria orders them by their place in its own index files, a side effect of its build (user decision 2026-12-22: ties keep the catalog order), so first pages share only part of their rows (run 51103463015) |
| type:relevance-medium | --mode exact --order relevance יצחק | 120855 | 120855 | 120855 | 0 | row 0 (0/50 common) | relevance order: tie order (intended) | same hits. By default ours ranks a plain word by Otzaria's match tiers, then base books first (issue #6, user decision), then catalog. With the option otzaria_relevance (bd5e1b5) the scores follow Otzaria 7.6.2's rule; lines of equal score stay in catalog order, while Otzaria orders them by their place in its own index files, a side effect of its build (user decision 2026-12-22: ties keep the catalog order), so first pages share only part of their rows (run 51103463015) |
| type:relevance-rare | --mode exact --order relevance זרזיר | 284 | 284 | 284 | 0 | row 0 (13/50 common) | relevance order: tie order (intended) | same hits. By default ours ranks a plain word by Otzaria's match tiers, then base books first (issue #6, user decision), then catalog. With the option otzaria_relevance (bd5e1b5) the scores follow Otzaria 7.6.2's rule; lines of equal score stay in catalog order, while Otzaria orders them by their place in its own index files, a side effect of its build (user decision 2026-12-22: ties keep the catalog order), so first pages share only part of their rows (run 51103463015) |
| type:relevance-words-common | --mode advanced --scope paragraph --order relevance אמר רבי | 156191 | 156191 | 156191 | 0 | row 0 (0/50 common) | relevance order: tie order (intended) | same hits. By default ours ranks a plain word by Otzaria's match tiers, then base books first (issue #6, user decision), then catalog. With the option otzaria_relevance (bd5e1b5) the scores follow Otzaria 7.6.2's rule; lines of equal score stay in catalog order, while Otzaria orders them by their place in its own index files, a side effect of its build (user decision 2026-12-22: ties keep the catalog order), so first pages share only part of their rows (run 51103463015) |
| type:relevance-words-medium | --mode advanced --scope paragraph --order relevance אברהם יצחק | 24747 | 24747 | 24747 | 0 | row 0 (0/50 common) | relevance order: tie order (intended) | same hits. By default ours ranks a plain word by Otzaria's match tiers, then base books first (issue #6, user decision), then catalog. With the option otzaria_relevance (bd5e1b5) the scores follow Otzaria 7.6.2's rule; lines of equal score stay in catalog order, while Otzaria orders them by their place in its own index files, a side effect of its build (user decision 2026-12-22: ties keep the catalog order), so first pages share only part of their rows (run 51103463015) |
| type:relevance-words-rare | --mode advanced --scope paragraph --order relevance זרזיר עורב | 162 | 162 | 162 | 0 | row 0 (16/50 common) | relevance order: tie order (intended) | same hits. By default ours ranks a plain word by Otzaria's match tiers, then base books first (issue #6, user decision), then catalog. With the option otzaria_relevance (bd5e1b5) the scores follow Otzaria 7.6.2's rule; lines of equal score stay in catalog order, while Otzaria orders them by their place in its own index files, a side effect of its build (user decision 2026-12-22: ties keep the catalog order), so first pages share only part of their rows (run 51103463015) |
| type:generation-common | --mode exact --order generation --generations @generations אמר | 823210 | 823211 | 823211 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; every other line equal |
| type:generation-medium | --mode exact --order generation --generations @generations יצחק | 120855 | 120855 | 120855 | 0 | same | equal | same count, books and first page |
| type:generation-rare | --mode exact --order generation --generations @generations זרזיר | 284 | 284 | 284 | 0 | same | equal | same count, books and first page |
| diff10:0 | --mode advanced --scope paragraph אברהם יצחק יעקב | 10227 | 10227 | 10227 | 0 | same | equal | same count, books and first page |
| diff10:1 | --mode advanced --scope paragraph בית המקדש | 21067 | 21067 | 21067 | 0 | same | equal | same count, books and first page |
| diff10:9 | --mode advanced --scope paragraph אלו דברים שאין להם שיעור | 1194 | 1194 | 1194 | 0 | same | equal | same count, books and first page |
| large:0 | --mode exact אמר | 823210 | 823211 | 823211 | 1 | same | entity rule (intended) | Otzaria's HTML rule deletes an entity (`&[^;]+;`), gluing the letters around it into one word (`&lt;ו&gt;אמר` -> ואמר); ours treats an entity as a word break (FtsLib rule). Line 7963799 (book 7535, `&lt;` / `&gt;` around a letter), checked against Otzaria 7.6.2's indexing path; every other line equal |
| large:1 | --mode exact תורה | 256038 | 256038 | 256038 | 0 | same | equal | same count, books and first page |
| large:2 | --mode exact ישראל | 473503 | 473503 | 473503 | 0 | same | equal | same count, books and first page |
| large:3 | --mode exact שבת | 247193 | 247193 | 247193 | 0 | same | equal | same count, books and first page |
| large:4 | --mode exact מצוה | 189996 | 189996 | 189996 | 0 | same | equal | same count, books and first page |
| large:5 | --mode exact פסח | 59200 | 59200 | 59200 | 0 | same | equal | same count, books and first page |
| large:6 | --mode exact ירושלים | 28007 | 28007 | 28007 | 0 | same | equal | same count, books and first page |
| large:7 | --mode exact אלקים | 37740 | 102656 | 102656 | 3045 | row 0 (0/50 common) | divine names (intentional) | divine-name placeholder spellings are query-side alternatives in ours, always on (issue #39, user decision): the ours-only lines hold the other spelling; Otzaria searches the typed spelling only (its few Otzaria-only lines carry footnotes) |
| large:8 | --mode exact נבוכדנצר | 4381 | 4381 | 4381 | 0 | same | equal | same count, books and first page |
| large:9 | --mode exact אחשורוש | 5556 | 5556 | 5556 | 0 | same | equal | same count, books and first page |
| large:10 | --mode exact רש"י | 362015 | 362015 | 362015 | 0 | same | equal | same count, books and first page |
| large:11 | --mode exact רמב"ם | 40114 | 40114 | 40114 | 0 | same | equal | same count, books and first page |
| large:12 | --mode exact רמב"ן | 17780 | 17780 | 17780 | 0 | same | equal | same count, books and first page |
| large:13 | --mode exact ז"ל | 508209 | 508209 | 508209 | 0 | same | equal | same count, books and first page |
| large:14 | --mode exact ע"ש | 308533 | 308533 | 308533 | 0 | same | equal | same count, books and first page |
| large:15 | --mode exact חז"ל | 59810 | 59810 | 59810 | 0 | same | equal | same count, books and first page |
| large:16 | --mode exact תוס' | 182424 | 182424 | 182424 | 0 | same | equal | same count, books and first page |
| large:17 | --mode exact רמבם | 40169 | 40169 | 40169 | 0 | same | equal | same count, books and first page |
| large:18 | --mode exact רשי | 363478 | 363479 | 363479 | 1 | same | Otzaria bug | one line holds a bare `&` with a `;` later in the line: Otzaria's entity rule `&[^;]+;` deletes every word up to it (Otzaria bug, as with 5babbce): line 3575814, checked against Otzaria 7.6.2's indexing path; every other line equal |
| large:19 | --mode exact זל | 508773 | 508773 | 508773 | 0 | same | equal | same count, books and first page |
| large:20 | --mode advanced --scope paragraph משה רבנו | 3701 | 3701 | 3701 | 0 | same | equal | same count, books and first page |
| large:21 | --mode advanced --scope paragraph אברהם יצחק יעקב | 10227 | 10227 | 10227 | 0 | same | equal | same count, books and first page |
| large:22 | --mode advanced --scope paragraph בית המקדש | 21067 | 21067 | 21067 | 0 | same | equal | same count, books and first page |
| large:23 | --mode advanced --scope paragraph קריאת שמע | 8124 | 8124 | 8124 | 0 | same | equal | same count, books and first page |
| large:24 | --mode advanced --scope paragraph תלמוד תורה | 9240 | 9240 | 9240 | 0 | same | equal | same count, books and first page |
| large:25 | --mode advanced --scope paragraph עבודה זרה | 17763 | 17763 | 17763 | 0 | same | equal | same count, books and first page |
| large:26 | --mode advanced --scope paragraph יום טוב | 42021 | 42021 | 42021 | 0 | same | equal | same count, books and first page |
| large:27 | --mode advanced --scope paragraph ארץ ישראל | 33813 | 33813 | 33813 | 0 | same | equal | same count, books and first page |
| large:28 | --mode advanced --distance 0 משה אהרן | 628 | 628 | 628 | 0 | same | equal | same count, books and first page |
| large:29 | --mode advanced --distance 3 משה אהרן | 4691 | 4691 | 4691 | 0 | same | equal | same count, books and first page |
| large:30 | --mode advanced --distance 0 שמע ישראל | 5735 | 5735 | 5735 | 0 | same | equal | same count, books and first page |
| large:31 | --mode advanced --distance 2 ויאמר משה | 7236 | 7236 | 7236 | 0 | same | equal | same count, books and first page |
| large:32 | --mode advanced --distance 1 אמר רבי | 75935 | 75935 | 75935 | 0 | same | equal | same count, books and first page |
| large:33 | --mode advanced --distance 0 רבי יוחנן | 35400 | 35400 | 35400 | 0 | same | equal | same count, books and first page |
| large:34 | --mode advanced --distance 5 רבי עקיבא | 17014 | 17014 | 17014 | 0 | same | equal | same count, books and first page |
| large:50 | --mode fuzzy --distance 1 יצחק | 140101 | 140101 | 140101 | 0 | same | equal | same count, books and first page |
| large:51 | --mode fuzzy --distance 1 ירושלים | 56312 | 56312 | 56312 | 0 | same | equal | same count, books and first page |
| large:52 | --mode fuzzy --distance 2 אברהם | 1055769 | 1055769 | 1055769 | 0 | same | equal | same count, books and first page |
| large:53 | --mode fuzzy --distance 1 שבת | 956067 | 956068 | 956068 | 1 | same | entity rule (intended) | as type:single-common: line 7963787 (book 7535, שכת&lt;ו&gt;ב), checked against Otzaria 7.6.2's indexing path; every other line equal |
| large:54 | --mode fuzzy --distance 1 רש"י | 625205 | 625206 | 625206 | 1 | same | Otzaria bug | one line holds a bare `&` with a `;` later in the line: Otzaria's entity rule `&[^;]+;` deletes every word up to it (Otzaria bug, as with 5babbce): line 3575814, checked against Otzaria 7.6.2's indexing path; every other line equal |
| large:58 | --mode advanced --scope paragraph תלמוד תורה כנגד כולם | 325 | 325 | 325 | 0 | same | equal | same count, books and first page |
| large:59 | --mode advanced --scope paragraph אלו דברים שאין להם שיעור | 1194 | 1194 | 1194 | 0 | same | equal | same count, books and first page |
| large:60 | --mode advanced --scope paragraph שמע ישראל ה' אלקינו ה' אחד | 692 | 1888 | 1888 | 417 | row 0 (5/50 common) | divine names (intentional) | divine-name placeholder spellings are query-side alternatives in ours, always on (issue #39, user decision): the ours-only lines hold the other spelling; Otzaria searches the typed spelling only (its few Otzaria-only lines carry footnotes) |
| words:0 | --mode advanced --scope paragraph ה' הארץ | 40673 | 40673 | 40673 | 0 | same | equal | same count, books and first page |
| words:1 | --mode advanced --distance 0 ר' עקיבא | 10701 | 10701 | 10701 | 0 | same | equal | same count, books and first page |
| words:2 | --mode advanced --distance 0 אמר ר | 40316 | 40316 | 40316 | 0 | same | equal | same count, books and first page |
| words:3 | --mode advanced --scope paragraph ב ג | 138070 | 138071 | 138071 | 1 | same | entity rule (intended) | as type:single-common: line 9323398 (book 8019, an entity between letters), checked against Otzaria 7.6.2's indexing path; every other line equal |
| words:4 | --mode advanced --distance 1 משה אהרן | 3225 | 3225 | 3225 | 0 | same | equal | same count, books and first page |
| words:5 | --mode advanced --distance 0 משה ו אהרן | 1 | 1 | 1 | 0 | same | equal | same count, books and first page |
| words:6 | --mode advanced --scope paragraph פרק 1 | 6575 | 6575 | 6575 | 0 | same | equal | same count, books and first page |
| words:7 | --mode advanced --scope paragraph סימן 12 | 282 | 282 | 282 | 0 | same | equal | same count, books and first page |
| words:8 | --mode advanced --distance 1 דף 2 עמוד | 0 | 0 | 0 | 0 | same | equal | same count, books and first page |
| words:9 | --mode exact ב5 | 7 | 7 | 7 | 0 | same | equal | same count, books and first page |
| words:11 | --mode fuzzy --distance 1 א | 5308258 | 5308262 | 5308262 | 4 | same | entity rule (intended) + not pinned | books 3083, 7923, 8445: one line each with an entity between letters (6726804, 9535661, 10549515; checked against Otzaria 7.6.2's indexing path); book 6748 (+1): not pinned (its lines give the same words as Otzaria's indexing path except line 5018026, a base64 image, where ours keeps 11 long tokens Otzaria drops; no short token differs) |
| words:12 | --mode advanced --distance 2 אמר ה | 16840 | 16840 | 16840 | 0 | same | equal | same count, books and first page |
| words:13 | --mode advanced --distance 0 ס"ק 3 | 1 | 1 | 1 | 0 | same | equal | same count, books and first page |
| rules:0 | --mode exact ע.ש | 309661 | 309661 | 309661 | 0 | same | equal | same count, books and first page |
| rules:1 | --mode exact עש | 309661 | 309661 | 309661 | 0 | same | equal | same count, books and first page |
| rules:2 | --mode exact א.ב | 58767 | 58767 | 58767 | 0 | same | equal | same count, books and first page |
| rules:3 | --mode exact וי[א]מר | 72547 | 72547 | 72547 | 0 | same | equal | same count, books and first page |
| rules:4 | --mode advanced --distance 0 ויאמר‏ משה | 3298 | 3298 | 3298 | 0 | same | equal | same count, books and first page |
| rules:5 | --mode exact the | 2776 | 2777 | 2777 | 1 | same | Otzaria bug | one line holds a bare `&` with a `;` later in the line: Otzaria's entity rule `&[^;]+;` deletes every word up to it (Otzaria bug, as with 5babbce): line 3760145 (`Shiur & made ... ;`), checked against Otzaria 7.6.2's indexing path; every other line equal |
| rules:6 | --mode exact torah | 53 | 53 | 53 | 0 | same | equal | same count, books and first page |
| rules:7 | --mode advanced --scope paragraph de la | 4 | 4 | 4 | 0 | same | equal | same count, books and first page |
| rules:8 | --mode exact בabc | 0 | 0 | 0 | 0 | same | equal | same count, books and first page |
| rules:9 | --mode exact και | 0 | 0 | 0 | 0 | same | equal | same count, books and first page |
| rules:10 | --mode exact תוס' | 182424 | 182424 | 182424 | 0 | same | equal | same count, books and first page |
| rules:11 | --mode advanced --distance 2 תוס' ד״ה | 50869 | 50869 | 50869 | 0 | same | equal | same count, books and first page |
| rules:12 | --mode advanced --distance 0 ר' יוחנן | 43780 | 43780 | 43780 | 0 | same | equal | same count, books and first page |
| rules:13 | --mode exact רש”י | 362015 | 362015 | 362015 | 0 | same | equal | same count, books and first page |
| rules:14 | --mode exact ז’ל | 38 | 38 | 38 | 0 | same | equal | same count, books and first page |
| rules:15 | --mode advanced --distance 3 רמב”ם הלכות | 1417 | 1417 | 1417 | 0 | same | equal | same count, books and first page |
| rules:16 | --mode exact שׂלום | 58313 | 58313 | 58313 | 0 | same | equal | same count, books and first page |
| rules:17 | --mode advanced --scope paragraph (הוצא) [היצא] | 237 | 237 | 237 | 0 | same | equal | same count, books and first page |
| rules:18 | --mode advanced --distance 1 היצא אותם | 1 | 1 | 1 | 0 | same | equal | same count, books and first page |
| rules:19 | --mode advanced --distance 1 משה אאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאאא רבנו | 0 | 1786 | 1786 | 399 | row 0 (0/50 common) | deliberate deviation | a query word of 128 bytes or more is dropped from the query, its position kept (user decision 2026-11-15); Otzaria keeps it as a required word and finds nothing |
| rules:20 | --mode advanced --distance 0 משה רבנו | 1738 | 1738 | 1738 | 0 | same | equal | same count, books and first page |
