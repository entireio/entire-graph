`with(s) { svcCall() }` in useWith calls Svc.svcCall on s, a parameter
declared as Svc. A bare call binds to a method only of a class the caller
can reach, and the resolver does not read the receiver a `with` block
gives, so the call gets no edge. Correct output would show
useWith -> Svc.svcCall.

check: lacks CALLS Kotlin:Kept.kt:function:useWith -> Kotlin:Base.kt:method:Svc.svcCall
