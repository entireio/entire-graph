In a.js, k, r and the catch variable k are local parameters or bindings, and
a.js does not import vendor.js. Yet the output has CALLS run -> vendor k, run2
-> vendor r, run3 -> vendor k and buildSheet -> vendor r. These bind calls of
local parameters to unrelated module functions and should be absent; b.js
(with the same patterns) correctly emits none.
