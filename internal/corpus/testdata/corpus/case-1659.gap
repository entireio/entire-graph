Class Marked, which carries two annotations (@Tag("x") @Other), is missing
from symbols. Its method go is emitted as a top-level function:go instead of a
method inside Marked. The annotated class and its container relation are lost;
correct output would have class Marked containing method go.

check: lacks symbol Kotlin:A.kt:class:Marked 
check: shows symbol Kotlin:A.kt:function:go 9-9
