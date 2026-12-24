Bag.add calls the PHP language constructs empty($x) and isset($x), yet
DATA_FLOWS edges add -> Bag.empty and add -> Bag.isset are emitted, binding
builtins to same-named methods of the class. No such edges should exist, as
the sibling no-method fixtures show.
