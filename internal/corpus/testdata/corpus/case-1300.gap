Types.h uses standard Objective-C `typedef NS_ENUM(NSInteger, MYColor)` and
`typedef NS_OPTIONS(NSUInteger, MYFlags)`, which produce an E_PARSE_ERROR and
make the build unsafe. The MYColor and MYFlags enum symbols (and their
members) are missing from symbols. Correct output would extract those enums
with no parse failure.

check: shows failure E_PARSE_ERROR "Types.h"
