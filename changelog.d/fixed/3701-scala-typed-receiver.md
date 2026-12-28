Scala calls now follow the declared receiver type in scope when a namesake
elsewhere defines the requested method. Qualified names and block imports
are resolved where the type is written. A field selector or an inner binding
no longer borrows an outer local’s type. The Scala identity revision advances
to invalidate cached call, constructor and signature edges.
