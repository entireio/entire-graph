`entire graph unused` lists functions, methods and types nothing in the
repository uses. A definition is listed only when no recorded relation uses it
and its name is written nowhere else in the repository's text files, so a call
the graph missed does not make used code look unused. Definitions that tests,
a framework or code outside the repository could still use are counted
separately, and `--status` lists them with the reason. Checks C, C#, Go, Java,
JavaScript, Python, Rust and TypeScript.
