The anonymous class declares its own `private B $dep`, and its go() calls
$this->dep->run(), which should resolve to B.run from Outer.anon.go. The
output has no call from go. It instead emits CALLS Outer.anon -> A.run, using
the outer class's A-typed dep. That edge has the wrong caller and the wrong
target.

check: lacks CALLS PHP:Use.php:function:Outer.anon.go -> PHP:Svc.php:method:B.run
check: shows CALLS PHP:Use.php:method:Outer.anon -> PHP:Svc.php:method:A.run
