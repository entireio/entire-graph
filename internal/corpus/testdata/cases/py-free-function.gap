`SearchIndexService.variables_manquantes()` in use.py is linked both to the
class method and to the module-level free function variables_manquantes in
svc.py (import_resolved), but only SearchIndexService is imported and the
receiver is the class, so the free-function edge is wrong.
`cls.variables_manquantes()` inside SearchIndexService.inner has no CALLS edge
to the method.
