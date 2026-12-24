Explicit interface implementations are mixed up: CALLS C.Get(IB) -> C.Get(IA)
and CALLS C.Get(IA) -> IA.Get / C.Get(IB) -> IB.Get exist although those
bodies only call LeafA and LeafB. OVERRIDES attaches IA's explicit impl to
both IA.Get and IB.Get, none for IB's. Also this.Get() in Use and c.Get() in
U.Go resolve to the explicit IA.Get implementation instead of the public Get.

check: shows CALLS C#:A.cs:method:C.Get#sig:64be123f119cb2bf -> C#:A.cs:method:C.Get#sig:ab0c750ee5bf04c0
check: shows OVERRIDES C#:A.cs:method:C.Get#sig:ab0c750ee5bf04c0 -> C#:A.cs:method:IB.Get
check: lacks OVERRIDES C#:A.cs:method:C.Get#sig:64be123f119cb2bf -> C#:A.cs:method:IB.Get
