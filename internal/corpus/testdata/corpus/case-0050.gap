Method calls and function calls with CJK/non-ASCII identifiers are missing.
`self.初始化()` in 数据处理 and `straße()` in STRASSE produce no CALLS edges, unlike
the ASCII twin file where the same structure yields CALLS edges.

check: lacks CALLS Python:cjk.py:method:道具处理类.数据处理 -> Python:cjk.py:method:道具处理类.初始化
check: lacks CALLS Python:cjk.py:function:STRASSE -> Python:cjk.py:function:straße
