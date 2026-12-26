Main.valid calls pkg.Status.OK.log() using the fully qualified name of the
imported enum, but no CALLS edge from valid to Status.log exists. The
imported-name call (imported) and the local-variable call (viaLocal) both
resolve. Correct output would also resolve valid -> pkg/Status.java
Status.log, while badConst and badPkg stay unresolved.

check: lacks CALLS Java:Main.java:method:Main.valid -> Java:pkg/Status.java:method:Status.log
