pub(super) fn mixin(signature: &str, expression: &str, add: &mut impl FnMut(&str, bool)) -> bool {
    if signature.starts_with("class extends ") {
        // An anonymous mixin extends its factory parameter. The
        // concrete base is known at the application site below.
        return false;
    }
    if expression.contains('(') && !expression.contains(',') {
        // Each unary mixin application contributes a base.
        let mut tail = expression.trim();
        while let Some((factory, arg)) = tail.split_once('(') {
            let Some(inner) = arg.strip_suffix(')') else {
                break;
            };
            add(factory, true);
            tail = inner.trim();
        }
        if !tail.contains(',') {
            add(tail, true);
        }
    } else {
        add(expression, true)
    }
    true
}
