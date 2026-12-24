The unnamed bit-field `unsigned : 1` in struct S is recorded as a symbol with
an empty name (C:a.c:field:, signature " : 1 unsigned") and has no container,
unlike S.a and S.b which are in C:a.c:struct:S. Correct output would omit the
anonymous padding field or contain it in S.

check: shows symbol C:a.c:field: 2-2
