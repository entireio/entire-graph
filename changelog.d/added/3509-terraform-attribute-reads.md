Terraform references now link to each resource or data source attribute
they read, alongside the existing block dependency. Explicit resource
addresses and scoped `self` reads resolve to the same attributes as direct
references. Dynamic iterators shadow matching resource names. The HCL
identity revision advances to refresh cached graphs with these links.
