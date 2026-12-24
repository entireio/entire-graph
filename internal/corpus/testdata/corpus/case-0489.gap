In nested.h the bodies of Inner::Method and Outer::om are empty, yet the
output has CALLS Inner.Method -> Outer.om and CALLS Outer.om -> Inner.Method.
No call exists in the source, so both CALLS edges should be absent.
