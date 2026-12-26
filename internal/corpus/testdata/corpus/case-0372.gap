Dog.pm declares `use parent -norequire, 'Animal'`, which is explicit
inheritance of the Animal package. No EXTENDS or INHERITS edge from package
Dog to package Animal appears anywhere in the output. main.pl also has
`&local_sub;`, and there is no CALLS edge from main to local_sub.

check: lacks EXTENDS Perl:lib/Dog.pm:module:Dog -> Perl:lib/Animal.pm:module:Animal
check: lacks INHERITS Perl:lib/Dog.pm:module:Dog -> Perl:lib/Animal.pm:module:Animal
check: lacks CALLS Perl:main.pl:function:main -> Perl:main.pl:function:local_sub
