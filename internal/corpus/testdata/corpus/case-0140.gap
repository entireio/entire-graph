test_gamma_direct and test_delta_direct each define a nested inner() and then
call inner(), but no CALLS edge exists from test_gamma_direct to its nested
inner (inner#sig:68c5435bfa75fc0a) or from test_delta_direct to
inner#sig:68c5435bfa75fc0a#2. Only the run_with_guard calls are recorded.
Correct output would show each test function calling its own locally defined
inner.

check: lacks CALLS Python:m.py:function:test_gamma_direct -> Python:m.py:function:inner#sig:68c5435bfa75fc0a
check: lacks CALLS Python:m.py:function:test_delta_direct -> Python:m.py:function:inner#sig:68c5435bfa75fc0a#2
