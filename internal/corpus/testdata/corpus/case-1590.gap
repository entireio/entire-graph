Mixed gets an INHERITS edge to the included module Drawable but none to its
superclass Base (class Mixed < Base). Mixed.go calling render and draw yields
no CALLS edges to Base.render or Drawable.draw. Correct output would include
Mixed -> Base and the two calls.
