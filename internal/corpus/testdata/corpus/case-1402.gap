In App.use, self.greet("x") with self typed App resolves to
App.greet#sig:8679... (the greet inside the anonymous Greeter, line 4) instead
of the real App.greet at line 11. Also App.make gets a CALLS edge to the
anonymous greet although make never calls greet. Correct output would resolve
use -> the line-11 greet and omit the make -> greet edge.

check: shows CALLS Java:App.java:method:App.make -> Java:App.java:method:App.greet#sig:86797157922d6768
check: shows CALLS Java:App.java:method:App.use -> Java:App.java:method:App.greet#sig:86797157922d6768
