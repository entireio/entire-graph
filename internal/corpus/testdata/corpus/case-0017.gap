Local variable `q` in Box.run is emitted as a field symbol (Box.run.q) and is
the source of CALLS q -> Box.run (its own enclosing method) and CALLS q ->
Sq.area. The enclosing-method self relation is spurious; calls should come
from Box.run only.

check: shows CALLS Swift:a.swift:field:Box.run.q -> Swift:a.swift:method:Box.run
