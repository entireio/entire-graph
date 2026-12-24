user() calls the language constructs/builtins empty, isset, unset, array,
list, eval and die, but DATA_FLOWS edges bind user to Bag.empty, Bag.isset,
Bag.unset, Bag.array, Bag.eval and Bag.die, which are methods of an unrelated
class. Only the real function call realfn should be linked, to the free
function realfn.
