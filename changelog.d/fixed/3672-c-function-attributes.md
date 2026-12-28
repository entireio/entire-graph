C functions with an annotation between the return type and name, such as
`static int __init helper(void)`, keep their ordinary signature and calls
without reporting a syntax error for the annotation.
