In Host.lam, the lambda parameter `svc` shadows the field, and items is
List<Other>, so `svc.handle()` should resolve to Other.handle. The output
instead has CALLS Host.lam -> Svc.handle, which is the shadowed field's type.
Also Host.recv `Builder().apply { handle() }` should call Builder.handle, but
it resolves to Host.handle.
