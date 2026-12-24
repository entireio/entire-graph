The `tally` calls in toplevel.py (`widget.tally()` after `import widget`),
toplevel.rb (`Widget.tally`) and blockcall.rb produce no CALLS edges. The JS
equivalent gets CALLS file:toplevel.js -> tally, and the Ruby call inside a
class method does get one. Correct output would link the top-level Python call
to widget.py tally and the top-level Ruby calls to Widget.tally.

check: lacks CALLS file:toplevel.py -> Python:widget.py:function:tally
check: lacks CALLS file:toplevel.rb -> Ruby:widget.rb:method:Widget.tally
