TypeScript imports now use the importing project's `customConditions` for
workspace package exports and private `#` imports. Calls follow the selected
file, even when two projects select different branches of the same package.
Inactive conditions and blocked targets no longer create local edges.
When an import selects its own file, calls no longer jump to a later
package target.
Local `paths` and import maps apply to the written specifier only. A
private alias can still name a workspace package shadowed by a local path.
When an active export's build output is missing, self-imports at the
repository root and workspace imports keep the matching package entry.
Node16 and NodeNext use the nearest package type for static imports.
Calls through local namespaces follow their own loader, even when they
shadow an outer import.
The TypeScript identity revision increases to invalidate cached targets.
