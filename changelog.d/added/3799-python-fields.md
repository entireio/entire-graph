Python classes now have `field` symbols, as classes in Go, Java and
TypeScript do: the names a class body assigns or annotates (dataclass,
`NamedTuple`, attrs, pydantic and enum members included), the names in
`__slots__`, and the attributes that methods give `self`. In the full
profile, `READS_FIELD` and `WRITES_FIELD` link the code that reads or changes
a field through `self`, a class, an annotated parameter or a variable with a
known class, following base classes in the repository. `entire graph impact
--symbol Account.balance` lists the readers. No other symbol or relation
changes, and `query` ranks as before. A changed class-level value or
annotation now shows in `diff` and `commit` as a change of the field instead
of the class. A name that one function, method or class shares with fields
still selects that definition in `def`, `neighbors`, `impact` and `path`, and
a `<file>:<line>` address inside a method still selects the method; the answer
names the fields, in JSON as `other_fields` and `other_fields_total`
(`from_other_fields` and `to_other_fields` in `path`).
The Python revision advances so both engines rebuild cached field records
and discard inferred links after an unknown reassignment.
