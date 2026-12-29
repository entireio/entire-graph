CUDA launches now record calls to the kernel and to helpers that compute
the launch configuration. CUDA and Metal kernels retain their signatures
and carry a searchable `kernel:<qualified name>` alias. All profiles
recognize CUDA kernels with expressions in `__launch_bounds__`. Fast and
syntax-only indexing falls back to the declaration scanner if the CUDA
grammar probe times out. The C++ identity revision advances to refresh
cached kernel declarations and calls.
