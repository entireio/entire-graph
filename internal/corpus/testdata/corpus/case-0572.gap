use_conn takes net::Conn* and calls c->close(), but the output resolves it to
liba/aaa_other.cc Conn.close (other::Conn) instead of liba/net.cc Conn.close
(net::Conn). Param and return type edges for net::Conn are also missing. The
call should target net.cc's close.
