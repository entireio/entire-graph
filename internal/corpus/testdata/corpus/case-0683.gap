`class GetSchema < BaseTool` has no EXTENDS or INHERITS relation to BaseTool,
although the same output resolves CALLS from GetSchema methods into BaseTool
methods. Correct output would include EXTENDS and INHERITS GetSchema ->
BaseTool.
