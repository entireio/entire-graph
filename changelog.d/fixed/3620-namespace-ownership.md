PHP and C++ namespaces now own their declarations. `def` distinguishes
classes with the same short name and accepts namespace-qualified names.
Imports select the matching class for signatures and calls.
The PHP and C++ identity revisions advance because namespace members
have new IDs. Headers with named C++ namespaces now use C++ in every
profile. This change to language routing advances the core revision
and invalidates all caches, including headers previously read as C.
