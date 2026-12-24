use_conn takes net::Conn* and calls c->close(), but the output resolves it to
liba/aaa_other.cc Conn.close (other::Conn) instead of liba/net.cc Conn.close
(net::Conn). Param and return type edges for net::Conn are also missing. The
call should target net.cc's close.

check: shows CALLS C++:liba/use.cc:function:use_conn -> C++:liba/aaa_other.cc:method:Conn.close#sig:ef2c267c11d1d3ab
check: lacks CALLS C++:liba/use.cc:function:use_conn -> C++:liba/net.cc:method:Conn.close#sig:ef2c267c11d1d3ab
