# Phase 1 ordered comparison

Both routes ran Rust build `c51cc6b7e` with companion SHA-256
`d1254862086d059e5841e9ba0e299261b5ce7544f7d1d82abcb0e06d38baccb3`. The baseline unset
`ENTIRE_GRAPH_NEXT`. The candidate set it to `all`.

Of 3,345 distinct inputs, 3,124 matched throughout.
The 1,942 corpus and language-matrix cases and
1,312 generated probes ran in syntax-only, fast and full.
The 91 pinned repositories ran in full.

| Input set | Distinct inputs | Identical | Different |
|---|---:|---:|---:|
| Corpus and matrix | 1,942 | 1,851 | 91 |
| Generated probes | 1,312 | 1,266 | 46 |
| Pinned repositories | 91 | 7 | 84 |

Mixed inputs count once in each family present. Whole input identical
requires byte agreement in every profile and stage, including order,
diagnostics and exit status. Family records equal compares the multiset
of records attributed to the family, so a change elsewhere in a mixed
input does not penalize it. Each old-only or new-only occurrence counts
once per profile and stage. A changed record counts on both sides.
File and symbol language, then relation source, determine attribution.
Shared covers summaries, diagnostics, refusals and unattributed rows.
Its input count includes inputs with shared differences or no family.

| Family | Inputs run | Whole input identical | Family records equal | Old only | New only |
|---|---:|---:|---:|---:|---:|
| apex | 46 | 43 | 46 | 0 | 0 |
| automation | 47 | 43 | 45 | 32 | 80 |
| beam | 77 | 50 | 55 | 104 | 136 |
| blood | 43 | 42 | 43 | 0 | 0 |
| c_family | 217 | 186 | 199 | 356 | 1,176 |
| dart | 102 | 80 | 99 | 24 | 40 |
| data | 123 | 97 | 112 | 984 | 1,040 |
| dotnet | 178 | 156 | 174 | 24 | 24 |
| functional | 67 | 56 | 65 | 24 | 104 |
| go | 209 | 169 | 180 | 124 | 12,500 |
| hcl | 66 | 52 | 65 | 0 | 44 |
| javascript | 601 | 527 | 550 | 3,988 | 70,212 |
| jvm | 257 | 215 | 233 | 161,576 | 43,344 |
| legacy | 47 | 44 | 47 | 0 | 0 |
| lisp | 66 | 57 | 66 | 0 | 0 |
| markup | 166 | 73 | 147 | 1,388 | 2,148 |
| pascal | 46 | 43 | 46 | 0 | 0 |
| php | 154 | 134 | 152 | 8 | 748 |
| python | 551 | 508 | 529 | 572 | 384 |
| qml | 43 | 12 | 13 | 0 | 432 |
| rattle | 43 | 41 | 42 | 12 | 16 |
| ruby | 109 | 86 | 105 | 0 | 468 |
| rust | 144 | 96 | 111 | 16,472 | 42,340 |
| scala | 82 | 67 | 79 | 0 | 36 |
| scientific | 98 | 81 | 94 | 44 | 44 |
| scripting | 90 | 76 | 90 | 0 | 0 |
| shell | 167 | 100 | 167 | 0 | 0 |
| solidity | 45 | 43 | 45 | 0 | 0 |
| swift | 122 | 101 | 119 | 64 | 76 |
| verilog | 50 | 47 | 50 | 0 | 0 |
| yaml | 164 | 71 | 103 | 656 | 7,564 |
| zig | 76 | 63 | 76 | 0 | 0 |
| shared | 219 | 15 | 21 | 1,312 | 1,408 |
| **All distinct inputs** | 3,345 | 3,124 | 3,129 | 187,764 | 184,364 |

| Comparison | Ordered streams | Identical |
|---|---:|---:|
| Fresh | 9,853 | 9,494 |
| Reused index | 9,853 | 9,494 |
| One-file edit, incremental | 9,853 | 9,494 |
| Edited tree, fresh | 9,853 | 9,494 |
| **All comparisons** | 39,412 | 37,976 |

Both engines also replayed cached output against their own fresh
output. 0 of 39,412 such checks differed.
Invalid ignore policies refuse indexing before replay. Their repeated
checks compare refusal diagnostics and exit codes.
Common rows out of order numbered 1,192.
The diagnostic channels differed 56 times and exit status differed 0 times.

The JavaScript three-level probe exposed the old-only outer to inner
call at exact resolution and 0.92 confidence.

Reproduction uses [the fixture runner](../../../../../tools/phase1/compare.py)
and [the repository comparison](../../../../../tools/phase1/repos.py).
