TypeScript imports now use the importing project's `customConditions` for
workspace package exports and private `#` imports. Calls follow the selected
file, even when two projects select different branches of the same package.
Inactive conditions and blocked targets no longer create local edges.
Local `paths` targets take precedence over package maps while preserving
scoped and global import maps. Node16 and NodeNext projects use the nearest
package type for static imports. Calls through local namespaces follow
their own loader, even when they shadow an outer import.
The TypeScript identity revision increases to invalidate cached targets.
