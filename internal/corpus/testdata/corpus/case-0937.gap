A valid NS_ENUM typedef with NS_SWIFT_NAME produces E_PARSE_ERROR and bogus
symbols named NS_ENUM, NS_SWIFT_NAME, StateIdle and StateOpen all covering the
same range; no State symbol exists. Macros are being emitted as type names and
enum members as types.

check: shows symbol C:State.h:type:NS_ENUM 
check: shows symbol C:State.h:type:StateOpen 
check: lacks symbol C:State.h:type:State 
