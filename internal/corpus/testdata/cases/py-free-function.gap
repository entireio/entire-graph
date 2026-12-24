`SearchIndexService.variables_manquantes()` in use.py is linked both to the
class method and to the module-level free function variables_manquantes in
svc.py (import_resolved), but only SearchIndexService is imported and the
receiver is the class, so the free-function edge is wrong.
`cls.variables_manquantes()` inside SearchIndexService.inner has no CALLS edge
to the method.

check: shows CALLS Python:use.py:function:a -> Python:svc.py:function:variables_manquantes
check: lacks CALLS Python:svc.py:method:SearchIndexService.inner -> Python:svc.py:method:SearchIndexService.variables_manquantes
