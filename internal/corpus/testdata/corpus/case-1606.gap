use.py function a calls SearchIndexService.variables_manquantes(), but the
output also emits CALLS a -> the module-level function
svc.py:function:variables_manquantes (import_resolved). The call is qualified
by the class and must resolve only to the
SearchIndexService.variables_manquantes method. The edge to the unrelated
same-named free function is wrong.
