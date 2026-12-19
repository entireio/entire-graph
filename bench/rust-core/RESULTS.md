# Rust core results

Keep the production provider in Go. Both engines can represent the kernel
graph in less than 700 MiB of median peak RSS with this limited projection.
Rust saved another 106 MiB on the kernel but took about a quarter second
longer. The main cost of generating these graphs remains upstream in parsing
and relation resolution, which both consumers share.

## Loading a graph and walking it

Each cell compares **compact Go → Rust**. Values are medians of four fresh
processes per engine. The [comparison harness](compare.py) alternated the
order within pairs after checking the outputs. The data came from the same
local files with warm filesystem caches. Wall time includes process startup,
reading and decoding, building both adjacency indexes, one batch of two-hop
walks and shutdown. CPU time sums user and system time. The machine was a
24 GiB arm64 Mac running Go 1.27.0 and Rust 1.97.1 in release mode.

| Input | Symbols | Relations | Wall seconds | CPU seconds | Peak RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Linux 6.12 | 1,949,359 | 3,313,683 | 1.929 → 2.175 | 2.273 → 2.101 | 695.0 → 589.5 (-15.2%) |
| Angular 19.0.0 | 73,475 | 145,903 | 0.060 → 0.067 | 0.073 → 0.065 | 35.6 → 26.6 (-25.3%) |
| Kubernetes 1.32.0 | 253,135 | 589,412 | 0.219 → 0.260 | 0.266 → 0.257 | 113.4 → 85.7 (-24.4%) |
| Linux net/ | 103,346 | 182,147 | 0.059 → 0.063 | 0.073 → 0.062 | 39.9 → 26.4 (-33.9%) |

Rust used less peak RSS in every pair. Median CPU time fell by 3–16% while
median elapsed time rose by 7–19%. The differences depend on the input,
runtime and host. Individual kernel wall times ranged from 1.73 to 2.27 s
for Go and 1.96 to 2.70 s for Rust. These short runs establish no general
ranking of language performance.

## Live stream from the provider

As a separate check, I piped the exporter directly into each executable
on the kernel's `net/` subtree. Four runs per engine after one warm-up
gave median wall times of 1.29 → 1.18 s and CPU times of 3.92 → 3.72 s.
The runs were noisy, with both configurations reaching 1.64 s or more.
The median peak of the two processes' combined sampled RSS fell from
275 to 267 MiB, about 3%. The provider alone accounted for roughly
240 MiB. The RSS sampler polled every 5 ms, omits Git children and can
double-count shared pages. This test measures a streaming experiment.
It leaves out full snapshot metadata, search ranking and durable stores.

The next useful experiment would replace the resolver's duplicate symbol
indexes with compact references in Go. To justify a native boundary, compare
against that version while preserving source locations, evidence, stable IDs,
partial failures and the public output contract.

## Coverage and reproduction

Use [the build instructions](README.md) with a committed source tree for each
release. The fast-profile provider at `68231786` exported all eligible files
without a file-count cap. Use these name batches with `compare.py`.

| Input | Names |
| --- | --- |
| Linux 6.12 | `tcp_sendmsg_locked schedule kmalloc printk sk_buff __missing__` |
| Angular 19.0.0 | `detectChangesInternal Component Injector createComponent renderComponent '' __missing__` |
| Kubernetes 1.32.0 | `syncPod Kubelet NewPod Pod Run __missing__` |
| Linux net/ | `tcp_sendmsg_locked tcp_sendmsg tcp_recvmsg sock_init sk_buff __missing__` |

Both engines matched the provider's symbol and edge counts. They produced
identical SHA-256 digests of the ordered symbol and edge dumps and identical
traversal counts and fingerprints. The empty Angular name matched 22 records.
An independent Python check also compared both engines against expected
dumps and breadth-first walks on 50 randomized graphs.

The engines share the provider's coverage limitations. Linux reported
44 parse errors and 34 oversized files. Angular reported 288 parse errors
and one oversized file. Kubernetes reported 35 parse errors, four minified
files and two oversized files. The networking subtree had no partial failures.
Parity covers the records the provider emitted.
