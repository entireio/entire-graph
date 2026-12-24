`export const { auth, signIn } = NextAuth({})` yields a single symbol
literally named `{ auth, signIn }`, and no symbols `auth` or `signIn`. So the
call `auth()` in page.ts has no target and no CALLS edge from `page`. Correct
output would have separate variable symbols auth and signIn.
