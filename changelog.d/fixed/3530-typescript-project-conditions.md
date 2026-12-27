TypeScript imports now use the importing project's `customConditions` for
workspace package exports and private `#` imports. Calls follow the selected
file, even when two projects select different branches of the same package.
Inactive conditions and blocked targets no longer create local edges.
Local `paths` targets take precedence over package maps. TypeScript
resolves CommonJS and ES imports independently and retains type-only targets.
The TypeScript identity revision increases to invalidate cached targets.
