In App.use, this.greet() resolves to the greet defined inside the anonymous
Greeter (line 4) rather than App's own greet at line 7, and App.make gets a
spurious CALLS edge to that anonymous greet. Correct output would resolve use
-> the line-7 greet and have no make -> greet call.
