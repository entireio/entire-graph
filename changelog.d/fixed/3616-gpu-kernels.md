CUDA launches now record calls to the kernel and to helpers that compute
the launch configuration. CUDA and Metal kernels retain their signatures
and carry a searchable `kernel:<qualified name>` alias. Fast and syntax-only
profiles recognize the kernel name after `__launch_bounds__`. The C++
identity revision advances to refresh cached kernel declarations and calls.
