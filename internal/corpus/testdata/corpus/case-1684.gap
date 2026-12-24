In Host.lam, items is a List<Other> and the lambda parameter svc shadows the
field svc, so svc.handle() should resolve to Other.handle. The output instead
emits CALLS lam -> Svc.handle, which resolves through the shadowed field. Also
recv, with Builder().apply { handle() }, resolves handle to Host.handle rather
than the Builder receiver's handle.
