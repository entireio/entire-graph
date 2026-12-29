C++ nested types and member aliases now carry their enclosing names even
without a namespace. Look up `Store.Record` and `Store.Record.m` by their
full names, including when the enclosing class is in a header reached
through other headers. A definition split across several headers keeps
the same full name on a fresh parse and a cache hit. The C++ identity
revision increases to refresh cached symbols and relations.
