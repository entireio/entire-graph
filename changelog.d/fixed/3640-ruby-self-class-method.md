Ruby: in the full profile, `self.class.limit` inside an instance method now
calls the class method `limit` of the enclosing class (in any reopening), with
or without parentheses. A superclass's class method is used only when the
superclass is known and nothing in the class, such as `extend` or `include`,
could supply the method instead. A class method defined or changed outside
the class body, a private class method, or a class named in a Ruby file that
does not parse also leaves the call unrecorded.
