SearchIndexService.run calls cls.variables_manquantes(1) inside a classmethod
of the same class, but there is no CALLS edge SearchIndexService.run ->
SearchIndexService.variables_manquantes. Correct output would include that
intra-class call.

check: lacks CALLS Python:apps/svc.py:method:SearchIndexService.run -> Python:apps/svc.py:method:SearchIndexService.variables_manquantes
