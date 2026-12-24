The destructuring export `export const { auth, handlers: h, signIn } =
NextAuth({})` is recorded as one symbol named `handlers`, and `auth` and
`signIn` get no symbols. As a result `page` calling the imported `auth()` has
no CALLS edge. Correct output would define variables auth, h (or handlers) and
signIn, and link page -> auth.
