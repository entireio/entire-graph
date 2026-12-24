The Scala 3 enums Color and Op are not emitted as symbols, and the method run
declared inside enum Op is emitted as a container-less top-level function.
Correct output would show enum symbols for Color and Op and run as a member of
Op.

check: shows symbol Scala:A.scala:function:run 6-6
