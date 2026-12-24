e_vm declares `var vm = this; vm.h();`, but there is no CALLS edge from K.e_vm
to K.h, although every other alias form (self, that, _this, me, s0) produces
one. Correct output would also include CALLS K.e_vm -> K.h.

check: lacks CALLS JavaScript:a.js:method:K.e_vm -> JavaScript:a.js:method:K.h
