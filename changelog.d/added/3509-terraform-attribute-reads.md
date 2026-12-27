Terraform references now link to each resource or data source attribute
they read, alongside the existing block dependency. Explicit resource
addresses and scoped `self` reads resolve to the same attributes as direct
references, including `self` in matching override blocks. Block and attribute
links ignore literal text, comments and names shadowed by iterators.
Intact declarations and reads keep their links when another argument in
the block has a syntax error. Incomplete selectors and ambiguous addresses
produce no links, even when the parser recovers only the duplicate header.
The HCL identity revision advances to refresh cached graphs with these changes.
