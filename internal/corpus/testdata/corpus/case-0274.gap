Main.valid calls pkg.Status.OK.log() with a fully qualified name, but no CALLS
edge from valid to Status.log is recorded, while imported, viaLocal and
viaParam all resolve to it. Correct output would include CALLS Main.valid ->
Status.log.

check: lacks CALLS Java:Main.java:method:Main.valid -> Java:pkg/Status.java:method:Status.log
