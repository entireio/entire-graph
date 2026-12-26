Scala methods sharing a line with a class header no longer appear to
construct the class. Real calls such as `new Service(r)` keep their
`CONSTRUCTS` edges. Scala revision 2 refreshes cached graphs that
contained the spurious edge.
