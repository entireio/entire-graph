Barrel re-exports that contain a block comment inside the export statement
(`export /* barrel */ * from './z'` and `export { q } /* from z */ from
'./z'`) are ignored. There is no CALLS from main.ts run to lib/z.ts x or
lib2/z.ts q, and no IMPORTS from lib/index.ts to lib/z.ts or lib2/index.ts to
lib2/z.ts. The same shapes without comments resolve in the sibling barrel
fixtures, so correct output would show both calls and the re-export import
edges.
