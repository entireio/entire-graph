CALLS Swift:a.swift:field:Dir.up -> Dir.area is spurious. An enum case `up`
does not call the area method declared next to it on the same line. Local
variables q and total are also emitted as field symbols.

check: shows CALLS Swift:a.swift:field:Dir.up -> Swift:a.swift:method:Dir.area
