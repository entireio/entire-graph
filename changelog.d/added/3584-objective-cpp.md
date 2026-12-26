The default engine now indexes Objective-C++ (`.mm`) files. It finds C and
C++ functions, classes, Objective-C methods and calls between them. Files
with syntax errors retain recovered symbols and report a partial failure.
Objective-C++ starts at revision 1 for semantic extraction. The core
revision advances because Objective-C and Objective-C++ messages can now
resolve to methods in `.mm` files.
