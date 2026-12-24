`class GetSchema < BaseTool` produces no EXTENDS/INHERITS edge to BaseTool,
and `text_response(1)` / `inst_helper` inside GetSchema produce no CALLS edges
at all. Correct output would show GetSchema extending BaseTool and calls
resolving through the superclass to BaseTool.text_response and
BaseTool.inst_helper, not to the unrelated class that happens to define the
same names.
