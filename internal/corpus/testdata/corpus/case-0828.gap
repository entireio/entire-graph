`export const { auth, signIn } = NextAuth({})` yields a single symbol
literally named `{ auth, signIn }`, and no symbols `auth` or `signIn`. So the
call `auth()` in page.ts has no target and no CALLS edge from `page`. Correct
output would have separate variable symbols auth and signIn.

check: shows symbol TypeScript:auth.ts:variable:{ auth, signIn } 2-2
check: lacks symbol TypeScript:auth.ts:variable:auth 
