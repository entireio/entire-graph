# Queries against cached reachability

## Angular

`device=AMD Radeon Pro W5700X nodes=8088 arcs=19115 init_ms=56.9306 upload_ms=1.2508 csr=108824 scratch=8346816 wide=2 cutoff=64`

`hops=2 cpu_postings_ms=1.1572 cpu_pack_ms=0.3327 metal_build_ms=5.8367 postings_bytes=270608 matrix_bytes=4141056`

`hops=8 cpu_postings_ms=9.9402 cpu_pack_ms=4.5449 metal_build_ms=1.0885 postings_bytes=5991768 matrix_bytes=4141056`

| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 0.0022 | 0.0179 | 0.0793 | 0.1261 | 0.0170 | 0.02× |
| 2 | 32 | 0.0051 | 0.0215 | 0.0848 | 0.1319 | 0.0170 | 0.04× |
| 2 | 512 | 0.0153 | 0.0288 | 0.0814 | 0.1374 | 0.0171 | 0.11× |
| 2 | 2048 | 0.0451 | 0.0396 | 0.0828 | 0.1348 | 0.0170 | 0.29× |
| 8 | 1 | 0.0024 | 0.0172 | 0.0797 | 0.1249 | 0.0170 | 0.02× |
| 8 | 32 | 0.0128 | 0.0292 | 0.0774 | 0.1292 | 0.0170 | 0.10× |
| 8 | 512 | 0.1347 | 0.0803 | 0.0859 | 0.2335 | 0.0172 | 0.34× |
| 8 | 2048 | 0.4658 | 0.2037 | 0.0872 | 0.2682 | 0.0172 | 0.32× |

## Kubernetes

`device=AMD Radeon Pro W5700X nodes=17435 arcs=70106 init_ms=58.3980 upload_ms=1.7180 csr=350208 scratch=17992920 wide=10 cutoff=64`

`hops=2 cpu_postings_ms=2.5161 cpu_pack_ms=1.2115 metal_build_ms=7.0634 postings_bytes=1032672 matrix_bytes=8926720`

`hops=8 cpu_postings_ms=9.2466 cpu_pack_ms=3.5569 metal_build_ms=1.9922 postings_bytes=3933976 matrix_bytes=8926720`

| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 0.0052 | 0.0317 | 0.1505 | 0.1484 | 0.0278 | 0.04× |
| 2 | 32 | 0.0101 | 0.0403 | 0.1559 | 0.1543 | 0.0278 | 0.07× |
| 2 | 512 | 0.0460 | 0.0495 | 0.1674 | 0.1577 | 0.0277 | 0.29× |
| 2 | 2048 | 0.1232 | 0.0839 | 0.1883 | 0.1675 | 0.0278 | 0.50× |
| 8 | 1 | 0.0056 | 0.0323 | 0.1730 | 0.1620 | 0.0277 | 0.03× |
| 8 | 32 | 0.0167 | 0.0408 | 0.1680 | 0.1538 | 0.0278 | 0.11× |
| 8 | 512 | 0.1247 | 0.0801 | 0.2022 | 0.2842 | 0.0278 | 0.28× |
| 8 | 2048 | 0.3936 | 0.1757 | 0.2247 | 0.2928 | 0.0278 | 0.60× |

## Linux

`device=AMD Radeon Pro W5700X nodes=74021 arcs=338310 init_ms=58.3272 upload_ms=4.4218 csr=1649392 scratch=76389672 wide=16 cutoff=64`

`hops=2 cpu_postings_ms=9.3411 cpu_pack_ms=12.0495 metal_build_ms=12.2447 postings_bytes=6786056 matrix_bytes=37898752`

`hops=8 cpu_postings_ms=78.1706 cpu_pack_ms=56.2864 metal_build_ms=10.1820 postings_bytes=35494908 matrix_bytes=37898752`

| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 0.0224 | 0.1031 | 0.9282 | 0.3784 | 0.0924 | 0.06× |
| 2 | 32 | 0.0417 | 0.0968 | 0.8748 | 0.3769 | 0.0924 | 0.11× |
| 2 | 512 | 0.2359 | 0.1889 | 0.9020 | 0.3890 | 0.0924 | 0.49× |
| 2 | 2048 | 0.7576 | 0.3723 | 0.9418 | 0.3878 | 0.0925 | 0.96× |
| 8 | 1 | 0.0217 | 0.0902 | 0.8960 | 0.3657 | 0.0925 | 0.06× |
| 8 | 32 | 0.0806 | 0.1491 | 0.9109 | 0.3851 | 0.0924 | 0.21× |
| 8 | 512 | 0.8988 | 0.4290 | 0.9565 | 0.4257 | 0.0926 | 1.01× |
| 8 | 2048 | 3.3915 | 1.3145 | 0.9929 | 0.4316 | 0.0926 | 2.30× |
