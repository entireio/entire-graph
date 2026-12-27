`func shadowed_inner(Tool): Tool.Part.new().run()` takes an untyped parameter
named `Tool`, which hides the global class `Tool` in the function. Its call
correctly gets no CALLS edge, but the type relations read from the signature
still name the class: PARAM_TYPE to Tool, and USES_TYPE to Tool and Tool.Part.
Correct output would show none of these three for Inline.shadowed_inner.

check: shows PARAM_TYPE GDScript:scripts/inline.gd:function:Inline.shadowed_inner -> GDScript:scripts/tool.gd:class:Tool
check: shows USES_TYPE GDScript:scripts/inline.gd:function:Inline.shadowed_inner -> GDScript:scripts/tool.gd:class:Tool
check: shows USES_TYPE GDScript:scripts/inline.gd:function:Inline.shadowed_inner -> GDScript:scripts/tool.gd:class:Tool.Part
