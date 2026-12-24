Conn.disconnect calls this.Host.endGame(), where the field Host is typed
GameRoom, so it should call GameRoom.endGame. Conn.direct calls the imported
class Host with Host.endGame(), so it should call Host.endGame. The output
instead has CALLS Conn.direct -> GameRoom.endGame and no call edge from
Conn.disconnect. The two are swapped or mis-resolved because the field named
Host shadows the imported class in the wrong scope.
