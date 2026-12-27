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
Class and struct definitions written outside a namespace keep their
qualified owner for member lookup. An unreadable qualifier no longer
discards the class, its methods or nested types. An unqualified C++ call
can find a single visible function through the namespaces of its declared
argument types. A method skips that lookup if an unresolved or dependent
base could hide the function. In plain C++ files, same-file calls retain
their original confidence and overload ambiguity evidence.
PHP top-level calls keep the class assigned to a receiver across later
imports. Reassignments, destructuring and loop targets clear stale types.
Calls inside a PHP branch, loop or try block use assignments that reach
them. PHP factories can declare a nullable class or document a single
return class in an attached PHPDoc comment when the native type is absent.
A bare PHP factory call can use a global function when no function in
the current namespace or explicit function import shadows it.
PHP and C++ receivers assigned from a factory use the return type in the
factory's scope. The PHP and C++ revisions advance for qualified IDs. The C++
revision also covers class lookup, receiver scopes, type bindings, namespace aliases,
transitive directives, declaration order across includes, qualified
aggregate definitions, same-file calls and cache recovery.
Headers with named C++ namespaces use C++ in every profile. If that probe
times out, the original reader still supplies declarations. A qualified
C++ call can reach a different function with the caller's name. Direct
C recursion keeps its self-edge. The core revision advances so caches
are rebuilt with these rules, shared header handling and parsed import sites.
