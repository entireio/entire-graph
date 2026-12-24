Mixed gets an INHERITS edge to the included module Drawable but none to its
superclass Base (class Mixed < Base). Mixed.go calling render and draw yields
no CALLS edges to Base.render or Drawable.draw. Correct output would include
Mixed -> Base and the two calls.

check: lacks INHERITS Ruby:a.rb:class:Mixed -> Ruby:a.rb:class:Base
check: lacks CALLS Ruby:a.rb:method:Mixed.go -> Ruby:a.rb:method:Base.render
