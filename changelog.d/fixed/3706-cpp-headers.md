C++ methods in `.h` headers now appear in all profiles, including declarations
without a body. Comments, strings and C linkage guards no longer turn a C
interface into C++. Numeric separators preserve C++ scope operators, and
plain C headers skip speculative grammar checks in shallow profiles.
The core identity revision advances because header language selection
changes cached records.
