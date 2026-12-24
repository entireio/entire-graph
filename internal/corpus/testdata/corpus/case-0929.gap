In 'module rec A ... and B ...' the second module B is not emitted, and B's
function g is emitted as OCaml:m.ml:method:A.g inside module A. Similarly
'class a ... and b ...' yields a single class a that also contains m2. B (with
g) and class b (with m2) should be separate symbols with the right containers.
