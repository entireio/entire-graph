The default engine now indexes Objective-C++ (`.mm`) files. It finds C and
C++ functions, classes, Objective-C methods and calls between them. Files
with syntax errors retain recovered symbols and report a partial failure.
The Objective-C++ cache revision covers the new declarations, calls through
namespace-local types and fields, and messages in inline struct methods.
The core revision also advances because Objective-C and Objective-C++
messages can now resolve to methods in `.mm` files.
