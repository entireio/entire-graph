Explicit interface implementations are mixed up: CALLS C.Get(IB) -> C.Get(IA)
and CALLS C.Get(IA) -> IA.Get / C.Get(IB) -> IB.Get exist although those
bodies only call LeafA and LeafB. OVERRIDES attaches IA's explicit impl to
both IA.Get and IB.Get, none for IB's. Also this.Get() in Use and c.Get() in
U.Go resolve to the explicit IA.Get implementation instead of the public Get.
