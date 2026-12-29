//! Production flow expressions. re! widens the identifier classes to Unicode
//! letters and, with them, turns each ASCII word boundary `(?-u:\b)` into a
//! Unicode one, so a variable such as `合计` has a boundary like `total`.
pub(super) fn return_call() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn ternary_return_call() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+[^?\n]+?\?[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^:\n]*\)[ \t\n\r\x0C]*:[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_if_return() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+if[ \t\n\r\x0C]+[^\n]+?[ \t\n\r\x0C]+else[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn js_fallback_return() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]*(?:\|\||\?\?)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_or_return() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+or[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn ternary_assign_call() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*[^?\n]+?\?[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^:\n]*\)[ \t\n\r\x0C]*:[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_if_assign() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+if[ \t\n\r\x0C]+[^\n]+?[ \t\n\r\x0C]+else[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn js_fallback_assign() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]*(?:\|\||\?\?)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn python_or_assign() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\([^\n]*?\)[ \t\n\r\x0C]+or[ \t\n\r\x0C]+(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn assign_call() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn destructured_assign_call() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*(?:\[[ \t\n\r\x0C]*([^\]\n]+)[ \t\n\r\x0C]*\]|\(?[ \t\n\r\x0C]*([A-Za-z_$][A-Za-z0-9_$]*(?:[ \t\n\r\x0C]*,[ \t\n\r\x0C]*[A-Za-z_$][A-Za-z0-9_$]*)+)[ \t\n\r\x0C]*\)?)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:await[ \t\n\r\x0C]+)?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn return_var() -> &'static crate::next::pattern::Regex {
    re!(r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#)
}
pub(super) fn return_property() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)return[ \t\n\r\x0C]+\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn alias_assign() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:(?:const|let|var)[ \t\n\r\x0C]+)?\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t]*(?::[^=\n]+)?[ \t]*(?::=|=)[ \t]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t]*(?:$|[;\r\n])"#
    )
}
pub(super) fn destructured_param_alias() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)[ \t\n\r\x0C]*\{([^{}\n]+)\}[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*=[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn local_object_var() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:\{[ \t\n\r\x0C]*\}|new[ \t\n\r\x0C]+[A-Za-z_$][A-Za-z0-9_$]*[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\))"#
    )
}
pub(super) fn object_literal_var() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?s)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*\{([^{}]*)\}"#
    )
}
pub(super) fn object_field_assign() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*=[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn local_collection_var() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(?:\[[ \t\n\r\x0C]*\]|new[ \t\n\r\x0C]+(?:Array|Set|Map)[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\))"#
    )
}
pub(super) fn collection_literal_var() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?s)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*\[([^\[\]]*)\]"#
    )
}
pub(super) fn collection_add() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*(?:push|append|add)[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\)"#
    )
}
pub(super) fn collection_set() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*set[ \t\n\r\x0C]*\([ \t\n\r\x0C]*[^,\n()]+[ \t\n\r\x0C]*,[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\)"#
    )
}
pub(super) fn collection_callback() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?-u:\b)\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\.[ \t\n\r\x0C]*(?:map|forEach|filter|flatMap|some|every|find)[ \t\n\r\x0C]*\("#
    )
}
pub(super) fn arrow_callback_param() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?s)^[ \t\n\r\x0C]*\(?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)(?:[ \t\n\r\x0C]*,[^)]*)?\)?[ \t\n\r\x0C]*=>"#
    )
}
pub(super) fn function_callback_param() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?s)^[ \t\n\r\x0C]*(?:async[ \t\n\r\x0C]+)?function(?:[ \t\n\r\x0C]+[A-Za-z_$][A-Za-z0-9_$]*)?[ \t\n\r\x0C]*\([ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)"#
    )
}
pub(super) fn destructured_assignment_variables() -> &'static crate::next::pattern::Regex {
    re!(r#"[A-Za-z_$][A-Za-z0-9_$]*"#)
}
pub(super) fn destructured_assignment_variables_re2() -> &'static crate::next::pattern::Regex {
    re!(r#"^[A-Za-z_$][A-Za-z0-9_$]*$"#)
}
pub(super) fn branch_assigned_return_flows_branch() -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?s)(?-u:\b)if[ \t\n\r\x0C]*\([^)]*\)[ \t\n\r\x0C]*\{(.*?)\}[ \t\n\r\x0C]*else[ \t\n\r\x0C]*\{(.*?)\}.*?(?-u:\b)return[ \t\n\r\x0C]+\$?([A-Za-z_$][A-Za-z0-9_$]*)(?-u:\b)"#
    )
}
pub(super) fn flow_call_site() -> &'static crate::next::pattern::Regex {
    re!(r#"(?-u:\b)([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*\(([^()\n]*)\)"#)
}
pub(super) fn forwarded_parameter_property() -> &'static crate::next::pattern::Regex {
    re!(r#"^([A-Za-z_$][A-Za-z0-9_$]*)\.([A-Za-z_$][A-Za-z0-9_$]*)$"#)
}
pub(super) fn forwarded_parameter_property_re2() -> &'static crate::next::pattern::Regex {
    re!(
        r#"^([A-Za-z_$][A-Za-z0-9_$]*)\[[ \t\n\r\x0C]*(?:"([^"]+)"|'([^']+)'|([0-9]+))[ \t\n\r\x0C]*\]$"#
    )
}
pub(super) fn forwarded_parameter_property_re3() -> &'static crate::next::pattern::Regex {
    re!(r#"^([A-Za-z_$][A-Za-z0-9_$]*)\[[ \t\n\r\x0C]*\]$"#)
}
pub(super) fn parameter_property_alias_forwarding_flows_assignment(
) -> &'static crate::next::pattern::Regex {
    re!(
        r#"(?m)(?-u:\b)(?:const|let|var)?[ \t\n\r\x0C]*\$?([A-Za-z_$][A-Za-z0-9_$]*)[ \t\n\r\x0C]*(?::[ \t\n\r\x0C]*[^=\n]+)?[ \t\n\r\x0C]*(?::=|=)[ \t\n\r\x0C]*(\$?[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*|\[[ \t\n\r\x0C]*(?:"[^"]*"|'[^']*'|[0-9]*)[ \t\n\r\x0C]*\]))"#
    )
}
