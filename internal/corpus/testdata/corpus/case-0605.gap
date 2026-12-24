use() calls the three same-file functions कि(), की() and के() defined above
it, but the output has no CALLS edges from use to any of them. Three CALLS use
-> कि/की/के edges should exist.

check: lacks CALLS Python:h.py:function:use -> Python:h.py:function:कि
check: lacks CALLS Python:h.py:function:use -> Python:h.py:function:की
check: lacks CALLS Python:h.py:function:use -> Python:h.py:function:के
