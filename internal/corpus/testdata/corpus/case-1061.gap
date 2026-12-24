The Scala 3 given instance intShow is not emitted as a symbol, and its members
show and helper are emitted as container-less top-level functions
(function:show, function:helper). The CALLS edge from show to helper therefore
hangs off orphan symbols; correct output would have a given symbol containing
both methods.

check: shows symbol Scala:A.scala:function:show 6-6
check: shows CALLS Scala:A.scala:function:show -> Scala:A.scala:function:helper
