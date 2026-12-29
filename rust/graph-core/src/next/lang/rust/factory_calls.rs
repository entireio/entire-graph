use super::*;

impl<'a> Calls<'a> {
    pub(super) fn rust_factory_types(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        stripped: &str,
        vars: &mut Variables,
    ) {
        // Infer assigned receiver-factory results without feeding newly
        // inferred names back into the same scan.
        let mut factories = HashMap::new();
        for c in re!(r"\b(?:let\s+(?:mut\s+)?)?([A-Za-z_]\w*)\s*(?::[^=\n]+)?=\s*([A-Za-z_]\w*)\s*\.\s*([A-Za-z_]\w*)\s*\(").captures_iter(stripped) {
                let Some((ty,_))=vars.methods.get(&c[2])else{continue};
                let Some(owner)=self.nearest(idx, from,ty,None)else{continue};
                let Some((factory,_))=idx.lookup(&owner.id,&c[3])else{continue};
                let Some(ret)=idx.returns.get(factory.file_path.as_str()).and_then(|m|m.get(factory.name.as_str())).and_then(|v|v.first())else{continue};
                let Some(binding) = c.get(1) else { continue; };
                let entry=factories.entry(binding.as_str()).or_insert(Some(ret));
                if *entry!=Some(ret){ *entry=None; }
            }
        for (name, ty) in factories {
            if let Some(ty) = ty {
                vars.methods
                    .entry(name.to_owned())
                    .and_modify(|v| v.1 = Source::Factory)
                    .or_insert((ty.clone(), Source::Factory));
            }
        }
    }
}
