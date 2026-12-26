In Host.lam, the lambda parameter `svc` shadows the field, and items is
List<Other>, so `svc.handle()` should resolve to Other.handle. The output
instead has CALLS Host.lam -> Svc.handle, which is the shadowed field's type.
Also Host.recv `Builder().apply { handle() }` should call Builder.handle, but
it resolves to Host.handle.

check: shows CALLS Kotlin:A.kt:method:Host.lam -> Kotlin:A.kt:method:Svc.handle
check: shows CALLS Kotlin:A.kt:method:Host.recv -> Kotlin:A.kt:method:Host.handle
