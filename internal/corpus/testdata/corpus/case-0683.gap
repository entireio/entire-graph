`class GetSchema < BaseTool` has no EXTENDS or INHERITS relation to BaseTool,
although the same output resolves CALLS from GetSchema methods into BaseTool
methods. Correct output would include EXTENDS and INHERITS GetSchema ->
BaseTool.

check: lacks EXTENDS Ruby:get_schema.rb:class:GetSchema -> Ruby:base_tool.rb:class:BaseTool
check: lacks INHERITS Ruby:get_schema.rb:class:GetSchema -> Ruby:base_tool.rb:class:BaseTool
