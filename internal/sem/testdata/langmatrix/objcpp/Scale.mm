static int increment(int n) { return n + 1; }
class Scale {
public:
    static int apply(int n) { return increment(n) * 2; }
};
@implementation Display
- (int)render:(int)amount { return Scale::apply(amount); }
- (int)refresh { return [self render:4]; }
@end
