The unnamed bit-field `unsigned : 1` is emitted as a symbol with an empty name
(C:a.c:field:, signature " : 1 unsigned") and no container, while named fields
S.a and S.b are contained in struct S. A nameless padding bit-field should not
be a standalone field symbol, or at minimum should be contained by struct S.

check: shows symbol C:a.c:field: 17-17
