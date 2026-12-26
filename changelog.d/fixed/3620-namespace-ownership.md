PHP and C++ namespaces now own their declarations. `def` distinguishes
classes with the same short name and accepts namespace-qualified names.
Imports select the matching class for signatures and calls, including
C++ imports from local headers. C++ lookup follows out-of-line definitions,
inline namespaces and qualified template types. A using directive takes
effect in the nearest namespace enclosing both sides. Header lookup agrees
with `IMPORTS`, and includes inside declarations leave nearby members intact.
The PHP and C++ revisions advance for qualified IDs. The C++ revision also
covers the corrected lookup, include parsing and cache recovery.
Headers with named C++ namespaces use C++ in every profile. If that probe
times out, the original reader still supplies declarations. These changes
to shared header handling advance the core revision and invalidate all caches.
