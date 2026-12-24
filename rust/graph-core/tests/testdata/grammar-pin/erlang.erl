% Valid Erlang constructs that the pinned grammar must keep.
% pin: function add
% pin: function start
% pin: module pin
% pin: struct ledger
-module(pin).
-export([add/2, start/0]).

-record(ledger, {total = 0 :: integer()}).

-spec add(#ledger{}, integer()) -> #ledger{}.
add(#ledger{total = T} = L, N) when N > 0 ->
    L#ledger{total = T + N};
add(L, _) ->
    L.

start() ->
    Pid = spawn(fun() -> ok end),
    Pid ! hello,
    ok.
