Full Go snapshots link function values in arguments, assignments, returns
and composite literals with `X-ENTIRE:REFERENCES`. Route handlers and
middleware retain references unless route dispatch already records a call
to that handler at the same site. The Go cache revision advances so
existing snapshots pick up these edges.
