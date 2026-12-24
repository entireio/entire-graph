Calls inside the anonymous classes are attributed wrongly. The anonymous-class
method go does not get a CALLS edge to B.run, and go2 does not get one to
A.run. Instead the enclosing Outer.anon gets CALLS -> A.run, using Outer's own
dep property type rather than the anonymous class's own dep property types.
Correct output would have go -> B.run and go2 -> A.run.

check: lacks CALLS PHP:Use.php:function:Outer.anon.go -> PHP:Svc.php:method:B.run
check: shows CALLS PHP:Use.php:method:Outer.anon -> PHP:Svc.php:method:A.run
