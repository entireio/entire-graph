A CONSTRUCTS edge from Plain.id to class Plain is emitted although def id: Int
= x does not construct anything. Also the enum Color (with derives Eq) is
missing from the symbols.

check: shows CONSTRUCTS Scala:Point.scala:method:Plain.id -> Scala:Point.scala:class:Plain
