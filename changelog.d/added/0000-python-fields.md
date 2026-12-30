Python classes now have `field` symbols, as classes in Go, Java and
TypeScript do: the names a class body assigns or annotates (dataclass,
`NamedTuple`, attrs, pydantic and enum members included), the names in
`__slots__`, and the attributes that methods give `self`. In the full
profile, `READS_FIELD` and `WRITES_FIELD` link the code that reads or changes
a field through `self`, a class, an annotated parameter or a variable with a
known class, following base classes in the repository. `entire graph impact
--symbol Account.balance` lists the readers. No existing symbol or relation
changes.
