Mine.java declares 'public @interface Mine {}' but no symbol is emitted for
Mine, so the annotation type is missing from symbols (symbols=5 only covers A
and its methods). A Mine annotation type symbol should exist.

check: lacks symbol Java:Mine.java:
