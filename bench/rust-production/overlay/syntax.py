"""Install the Rust syntax walk in the production parser. Keep Go as test oracle."""


def patch(files):
    path = "internal/sem/parser.go"
    signature = "func walkEntities(ctx context.Context, node *sitter.Node, src []byte, language, scope string, stop func() bool, entities *[]Entity) (depthExceeded bool) {"
    assert files[path].count(signature) == 1
    files[path] = files[path].replace(signature, signature.replace("walkEntities(", "goWalkEntities("))
