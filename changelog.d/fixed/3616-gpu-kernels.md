CUDA launches now record calls to the kernel and to helpers that compute
the launch configuration. CUDA and Metal kernels retain their signatures
and carry a searchable `kernel:<qualified name>` alias. The C++ identity
revision advances to refresh cached kernel declarations and calls.
