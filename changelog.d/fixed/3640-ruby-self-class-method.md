Ruby: in the full profile, `self.class.limit` inside an instance method now
calls the class method `limit` of the enclosing class (in any reopening), with
or without parentheses. A superclass's class method is used only when the
superclass is known and nothing in the class could supply the method instead.
The call stays unrecorded when a module the class extends or includes is not
in the repository or has an `included` or `extended` hook, when a class-body
call names the method (`class_attribute :limit`) after its `def` or in another
reopening, or when the class or one of its ancestors defines an instance method
named `class`. A class method defined or changed outside the class body, a
private class method, or a class named in a Ruby file that does not parse also
leaves the call unrecorded; such a change is matched to the class by its full
constant path, so `Admin::Client` no longer hides the edges of `Api::Client`.
