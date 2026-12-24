Valid NS_CLOSED_ENUM(NSInteger, Mode) typedef triggers E_PARSE_ERROR and the
symbol is named ModeCurrent (the last enumerator) instead of Mode. Correct
output would emit a Mode symbol without a parse failure.

check: shows symbol Objective-C:Mode.h:type:ModeCurrent 
check: lacks symbol Objective-C:Mode.h:type:Mode 
