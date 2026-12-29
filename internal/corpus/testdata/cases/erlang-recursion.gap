The recursive call in sum/2 takes two arguments. The resolver drops
the argument count and excludes the caller, leaving sum/1 as an
incorrect exact target. Only the call from sum/1 to sum/2 is valid.
check: shows CALLS Erlang:steps.erl:function:sum#sig:4db81422bafd5d46 -> Erlang:steps.erl:function:sum#sig:8510dab7e25e3deb
