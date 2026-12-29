Swift nested types and their members now include the full enclosing type
in names such as `Store.Record` and `Store.Record.m`, including types
declared in extensions. Types local to a property initializer or getter
keep their own members. Property chains can use short, partially qualified
or module-qualified receiver names. A module prefix must match an import
or a Swift package target. Objective-C messages use the exported class
name when calling nested Swift methods. The Swift identity revision
increases to refresh cached symbols and relations.
