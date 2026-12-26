OCaml `let rec even ... and odd ...` defines two functions, but only `even` is
emitted (its range swallows odd's text) and there is no symbol for odd, so
even -> odd and odd -> even calls are missing. Likewise `and b = C of a`
yields no type b symbol.

check: lacks symbol OCaml:a.ml:function:odd 
check: lacks CALLS OCaml:a.ml:function:even -> OCaml:a.ml:function:odd
