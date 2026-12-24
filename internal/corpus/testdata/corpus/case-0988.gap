SessionStore.h calls $x->helper() (a method call on an untyped receiver) but
CALLS SessionStore.h -> the free function helper (exact) is emitted. The call
should not resolve to a global function.
