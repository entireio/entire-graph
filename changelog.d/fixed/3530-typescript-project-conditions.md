TypeScript imports now use the importing project's `customConditions` for
workspace package exports and private `#` imports. Calls follow the selected
file, even when two projects select different branches of the same package.
Inactive conditions and blocked targets no longer create local edges.
Local `paths` and import maps apply to the written specifier only. A
private alias can still name a workspace package shadowed by a local path.
For missing build outputs, source lookup respects the exporting package's
`outDir` and `rootDir`. Node16 and NodeNext projects use the nearest
package type for static imports. Calls through local namespaces follow
their own loader, even when they shadow an outer import.
The TypeScript identity revision increases to invalidate cached targets.
