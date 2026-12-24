The header declarations produce edges that do not exist in source: CALLS
Base.svc_ (a field) -> Shared, CALLS Derived.Go -> Derived.Go2 and CALLS
Derived.Go2 -> svc.cpp Go. None of these declarations has a body or call. The
only real calls are Derived::Go in svc.cpp calling Shared() and svc_.Run(),
and viaAlias calling Run.
