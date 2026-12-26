Ruby: in the full profile, `self.class.limit` inside an instance method now
calls the class method `limit` of the enclosing class (in any reopening), with
or without parentheses. A superclass's class method is used only when the
superclass is known and nothing in the class, such as `extend` or `include`,
could supply the method instead. Otherwise no call is recorded.
