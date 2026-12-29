Full Go snapshots link function values in arguments, assignments, short
declarations, returns and composite literals with `X-ENTIRE:REFERENCES`.
Route handlers and middleware retain references unless route dispatch
already records a call to that handler at the same site. Go revision 19
refreshes cached references and removes false calls when a local
function runs on the next line.
