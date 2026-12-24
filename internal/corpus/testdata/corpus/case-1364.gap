The Java classes emit CALLS JBase.compute -> JBase.shared and JBase.shared ->
JBase.compute (name_only), plus a SIMILAR_TO between them. Neither method body
calls anything (`return "b"` and `return 1`), so these CALLS edges are
spurious. Correct output would have no CALLS edges in the Java file.
