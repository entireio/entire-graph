A test is no longer linked by its name to a same-named symbol of another
language it cannot call: a name match links within the test's language family
(such as C with C++ and Swift, or Java with Kotlin), from any test to native
C, C++ or CUDA code, or to code the test's file imports under that name, so a
Python test no longer links to a same-named Go or Swift function.
