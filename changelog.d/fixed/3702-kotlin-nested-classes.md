Kotlin nested classes and their members now include the enclosing type in
their names, so `Store.Record` and `Store.Record.m` stay distinct from
similarly named declarations in other classes. The Kotlin identity revision
increases to refresh cached symbol IDs.
