In hidden(), Repo2 is shadowed by a local object const Repo2 = { save() {} },
yet Repo2.save() is linked by CALLS to the imported class method Repo2.save in
repo2.ts. It should resolve to the local object method (use2.ts method:save)
or not at all.

check: shows CALLS TypeScript:use2.ts:function:hidden -> TypeScript:repo2.ts:method:Repo2.save
