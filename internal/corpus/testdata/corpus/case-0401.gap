In app.py, `def f(User): return User.save()` takes a parameter named User that
shadows the imported class. The output still emits CALLS f ->
models.py:User.save (type_inferred) and USES_TYPE f -> models.User. Only
real_cls, which uses the module-level import, should have those edges. Compare
the correct handling of the shadowed `config` parameter in load().
