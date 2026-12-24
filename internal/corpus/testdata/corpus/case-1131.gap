Both the table with the Cyrillic name заказы_клиентов and the view в_заказы
are emitted with the symbol name _ (table:_ and view:_), and the view
signature is cut to end at FROM заказы_. The valid identifiers are mangled, so
the names and the view-to-table relation are lost.
