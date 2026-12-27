// Valid Objective-C constructs that the pinned grammar must keep.
// pin: class Circle
// pin: function helper
// pin: interface Shape
// pin: method Circle.area
// pin: method Circle.initWithRadius:
// pin: method Circle.unit
#import <Foundation/Foundation.h>

@protocol Shape
- (double)area;
@end

@interface Circle : NSObject <Shape>
@property (nonatomic) double radius;
- (instancetype)initWithRadius:(double)radius;
+ (Circle *)unit;
@end

@implementation Circle
- (instancetype)initWithRadius:(double)radius {
    self = [super init];
    _radius = radius;
    return self;
}
- (double)area { return 3.14 * _radius * _radius; }
+ (Circle *)unit { return [[Circle alloc] initWithRadius:1]; }
@end

int helper(int x) { return x; }
