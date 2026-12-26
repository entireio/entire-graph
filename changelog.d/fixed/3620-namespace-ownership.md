PHP and C++ namespaces now own their declarations. `def` distinguishes
classes with the same short name and accepts namespace-qualified names.
Imports select the matching class for signatures and calls, including
C++ imports from local headers. C++ lookup follows out-of-line definitions
and inline namespaces. The PHP and C++ revisions advance for qualified
IDs and the C++ revision also covers the corrected lookup and cache recovery.
Headers with named C++ namespaces use C++ in every profile. If that probe
times out, the original reader still supplies declarations. These changes
to shared header handling advance the core revision and invalidate all caches.
