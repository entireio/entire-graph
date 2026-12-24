In a.js, `k` and `helper` are callback parameters (`function (k) { return
k(m); }` and `(helper) => helper(m)`), but the output links `run ->
vendor.js:k` and `run2 -> vendor.js:helper`. a.js imports nothing from
vendor.js, and each call is to the local parameter. Neither CALLS edge (nor
the matching DATA_FLOWS) should exist.

check: shows CALLS JavaScript:a.js:function:run -> JavaScript:vendor.js:function:k
check: shows CALLS JavaScript:a.js:function:run2 -> JavaScript:vendor.js:function:helper
