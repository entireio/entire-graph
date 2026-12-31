tagged calls tag via a tagged template literal (tag`x`) but no CALLS edge
tagged -> tag is emitted, while the ordinary call in ctl is resolved.

check: lacks CALLS JavaScript:q.js:function:tagged -> JavaScript:q.js:function:tag
