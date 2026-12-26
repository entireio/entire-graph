Valid typedef NS_ENUM(NSInteger, Mode) with API_DEPRECATED-annotated
enumerator raises E_PARSE_ERROR and the symbol is named ModeCurrent rather
than Mode. Correct output would show a Mode type symbol and no parse failure.

check: shows symbol Objective-C:Mode.h:type:ModeCurrent 
check: lacks symbol Objective-C:Mode.h:type:Mode 
