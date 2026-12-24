Both the table with the Cyrillic name заказы_клиентов and the view в_заказы
are emitted with the symbol name _ (table:_ and view:_), and the view
signature is cut to end at FROM заказы_. The valid identifiers are mangled, so
the names and the view-to-table relation are lost.

check: shows symbol SQL:s.sql:table:_ 1-1
check: shows symbol SQL:s.sql:view:_ 3-3
