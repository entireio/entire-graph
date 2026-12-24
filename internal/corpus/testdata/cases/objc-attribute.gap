The `__attribute__((objc_root_class)) @interface Box @end` declaration is
emitted as symbol class:objc_root_class (3-5) instead of Box. The attribute is
taken as the class name. Correct output would name the interface declaration
Box.

check: shows symbol Objective-C:Mixed.m:class:objc_root_class 
check: lacks symbol Objective-C:Mixed.m:class:Box 3-5
