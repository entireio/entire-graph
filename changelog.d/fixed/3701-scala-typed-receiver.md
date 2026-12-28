Scala calls now follow the declared receiver type in scope when a namesake
elsewhere defines the requested method. Qualified names and block imports
are resolved where the type is written. The Scala identity revision advances
to invalidate cached call, constructor and signature edges.
