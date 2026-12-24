User.A calls Bag<Payload>.Make(), which is a static method of the local class
Bag, but no CALLS edge from User.A to Bag.Make exists. The other call shapes
(A2, B, C, D, D2) are all resolved. Correct output would include CALLS User.A
-> Bag.Make.

check: lacks CALLS C#:a.cs:method:User.A -> C#:a.cs:method:Bag.Make
