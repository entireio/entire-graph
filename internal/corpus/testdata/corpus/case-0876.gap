Ledger imports bank.core.zero explicitly and calls zero(), but the call
resolves to external:symbol:bank.core.zero.zero although bank.core.zero is
defined in Money.kt, while the wildcard-import case in Wild.kt resolves
correctly. Likewise Alias.total calling M(1) with 'import bank.core.Money as
M' resolves to an external symbol instead of a construct edge to Money, and
w/Wild.kt has no import edge to Money.kt.
