# Queries against cached reachability

## Angular

`device=AMD Radeon Pro W5700X nodes=8088 arcs=19115 init_ms=60.4202 upload_ms=1.2879 csr=108824 scratch=8346816 wide=2 cutoff=64`

`hops=2 cpu_postings_ms=1.1588 cpu_pack_ms=0.3265 metal_build_ms=5.9086 postings_bytes=270608 matrix_bytes=4141056`

`hops=8 cpu_postings_ms=10.0219 cpu_pack_ms=4.7776 metal_build_ms=1.0787 postings_bytes=5991768 matrix_bytes=4141056`

| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 0.0024 | 0.0169 | 0.0812 | 0.1286 | 0.0172 | 0.02× |
| 2 | 32 | 0.0045 | 0.0211 | 0.0785 | 0.1273 | 0.0173 | 0.04× |
| 2 | 512 | 0.0150 | 0.0268 | 0.0789 | 0.1303 | 0.0173 | 0.12× |
| 2 | 2048 | 0.0449 | 0.0383 | 0.0821 | 0.1318 | 0.0171 | 0.29× |
| 8 | 1 | 0.0025 | 0.0174 | 0.0832 | 0.1366 | 0.0173 | 0.02× |
| 8 | 32 | 0.0141 | 0.0261 | 0.0884 | 0.1373 | 0.0172 | 0.10× |
| 8 | 512 | 0.1314 | 0.0746 | 0.0806 | 0.1448 | 0.0172 | 0.51× |
| 8 | 2048 | 0.4538 | 0.2021 | 0.0883 | 0.2676 | 0.0172 | 0.33× |

## Kubernetes

`device=AMD Radeon Pro W5700X nodes=17435 arcs=70106 init_ms=58.2817 upload_ms=1.7546 csr=350208 scratch=17992920 wide=10 cutoff=64`

`hops=2 cpu_postings_ms=2.3415 cpu_pack_ms=1.1035 metal_build_ms=6.2991 postings_bytes=1032672 matrix_bytes=8926720`

`hops=8 cpu_postings_ms=8.3580 cpu_pack_ms=3.2294 metal_build_ms=1.9537 postings_bytes=3933976 matrix_bytes=8926720`

| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 0.0053 | 0.0310 | 0.1613 | 0.1534 | 0.0280 | 0.03× |
| 2 | 32 | 0.0094 | 0.0326 | 0.1512 | 0.1443 | 0.0280 | 0.06× |
| 2 | 512 | 0.0440 | 0.0502 | 0.1703 | 0.1776 | 0.0280 | 0.25× |
| 2 | 2048 | 0.1134 | 0.0800 | 0.1734 | 0.1584 | 0.0280 | 0.50× |
| 8 | 1 | 0.0055 | 0.0290 | 0.1528 | 0.1426 | 0.0280 | 0.04× |
| 8 | 32 | 0.0164 | 0.0350 | 0.1497 | 0.1481 | 0.0280 | 0.11× |
| 8 | 512 | 0.1092 | 0.0782 | 0.1790 | 0.2790 | 0.0280 | 0.28× |
| 8 | 2048 | 0.3743 | 0.1740 | 0.1999 | 0.2874 | 0.0281 | 0.61× |

## Linux

`device=AMD Radeon Pro W5700X nodes=74021 arcs=338310 init_ms=63.0599 upload_ms=3.9315 csr=1649392 scratch=76389672 wide=16 cutoff=64`

`hops=2 cpu_postings_ms=9.1396 cpu_pack_ms=11.1664 metal_build_ms=14.9116 postings_bytes=6786056 matrix_bytes=37898752`

`hops=8 cpu_postings_ms=76.6700 cpu_pack_ms=52.8685 metal_build_ms=10.9000 postings_bytes=35494908 matrix_bytes=37898752`

| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 0.0220 | 0.0931 | 0.8639 | 0.3743 | 0.0924 | 0.06× |
| 2 | 32 | 0.0447 | 0.1001 | 0.8629 | 0.3784 | 0.0924 | 0.12× |
| 2 | 512 | 0.2274 | 0.1946 | 0.8994 | 0.3738 | 0.0925 | 0.52× |
| 2 | 2048 | 0.7401 | 0.3775 | 0.9039 | 0.3933 | 0.0926 | 0.96× |
| 8 | 1 | 0.0221 | 0.0812 | 0.8533 | 0.3744 | 0.0924 | 0.06× |
| 8 | 32 | 0.0763 | 0.1364 | 0.8684 | 0.3782 | 0.0925 | 0.20× |
| 8 | 512 | 0.8622 | 0.4258 | 0.9126 | 0.4494 | 0.0926 | 0.95× |
| 8 | 2048 | 3.4106 | 1.3337 | 0.9433 | 0.4272 | 0.0926 | 2.21× |
