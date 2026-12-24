Kid is declared with both `use parent -norequire, 'Base'` and `our @ISA =
('Base')`, yet no EXTENDS or INHERITS edge from module Kid to module Base is
emitted. `&local_sub;` inside Kid.run is also not recorded, so there is no
CALLS Kid.run -> Kid.local_sub. Correct output would show Kid extending Base
and run calling local_sub.

check: lacks EXTENDS Perl:lib/Kid.pm:module:Kid -> Perl:lib/Base.pm:module:Base
check: lacks INHERITS Perl:lib/Kid.pm:module:Kid -> Perl:lib/Base.pm:module:Base
check: lacks CALLS Perl:lib/Kid.pm:function:Kid.run -> Perl:lib/Kid.pm:function:Kid.local_sub exact
