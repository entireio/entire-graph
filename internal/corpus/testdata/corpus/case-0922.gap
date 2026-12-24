The NS_ENUM and NS_CLOSED_ENUM typedefs in a valid header produce an
E_PARSE_ERROR partial failure, and the resulting symbols are mislabeled: the
State enum is emitted as type StateIdle and Mode as type ModeCurrent (named
after the last enumerator) instead of State and Mode. Correct output would
show symbols State and Mode with no parse error.

check: shows symbol Objective-C:Enums.h:type:StateIdle 
check: lacks symbol Objective-C:Enums.h:type:State 
check: lacks symbol Objective-C:Enums.h:type:Mode 
