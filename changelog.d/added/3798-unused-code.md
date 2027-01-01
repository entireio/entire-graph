`entire graph unused` lists functions, methods and types with no use found in
the repository: no recorded relation uses them and their name is written
nowhere else in its text files. Definitions that tests, a framework or code
outside the repository could still use are counted separately, and `--status`
lists them with the reason. This includes JavaScript, TypeScript and Python
classes and TypeScript enums that may run code during initialization, plus
Python functions whose headers may run code when defined.
Check a definition before deleting it, since a name built at run time can
be missed. Covers C, C#, Go, Java, JavaScript, Python, Rust and TypeScript.
