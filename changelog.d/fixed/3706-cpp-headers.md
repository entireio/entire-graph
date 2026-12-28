C++ methods in `.h` headers now appear in all profiles, including declarations
without a body. Comments, strings and C linkage guards no longer turn a C
interface into C++. An unguarded `extern "C"` in a macro definition still
identifies C++ headers. Raw strings and numeric separators no longer hide
C++ scope operators in adjacent code. Plain C headers skip speculative
grammar checks in shallow profiles.
The core identity revision advances because header language selection
changes cached records.
