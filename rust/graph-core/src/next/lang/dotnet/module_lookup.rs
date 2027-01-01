use super::*;
impl<'a> Modules<'a> {
    // The file declaring a C# type, else the namespace of that name.
    pub(in crate::edges) fn csharp_type(&self, spec: &str) -> Option<(usize, f64, &'static str)> {
        self.csharp
            .resolve_type(spec)
            .or_else(|| self.csharp.resolve(spec))
    }
}
