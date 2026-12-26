PHP and C++ namespaces now own their declarations. `def` distinguishes
classes with the same short name and accepts namespace-qualified names.
Imports select the matching class for signatures and calls, including
C++ imports from local headers. C++ lookup follows out-of-line definitions,
inline namespaces and qualified template types. C++ also resolves calls to
qualified function templates and follows chains of namespace-level
`using` declarations. Unqualified calls prefer class and inherited methods
over namespace functions. Inner `auto` declarations shadow outer receivers
until their block ends. Calls and types follow scoped namespace aliases
and transitive `using namespace` directives. Ambiguous targets stay
unresolved. A directive takes effect in the nearest namespace enclosing
both sides. Namespace aliases in headers keep the target visible where
they were declared. Prototypes and forward declarations in included headers
make later definitions visible from the include onward. Header lookup agrees
with `IMPORTS`, and includes inside declarations leave nearby members intact.
The PHP and C++ revisions advance for qualified IDs. The C++ revision also
covers class lookup, receiver scopes, type bindings, namespace aliases,
transitive directives, declaration order across includes and cache recovery.
Headers with named C++ namespaces use C++ in every profile. If that probe
times out, the original reader still supplies declarations. These changes
to shared header handling advance the core revision and invalidate all caches.
