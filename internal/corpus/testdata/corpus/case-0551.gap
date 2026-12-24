In U.Mk, `new List<int>()` and `new WaitForSeconds(1)` are object creations of
external types, but the output has CALLS Mk -> Helpers.List and CALLS Mk ->
Helpers.WaitForSeconds, binding them to unrelated methods of the same names.
These CALLS edges should not exist.

check: shows CALLS C#:A.cs:method:U.Mk -> C#:B.cs:method:Helpers.List
check: shows CALLS C#:A.cs:method:U.Mk -> C#:B.cs:method:Helpers.WaitForSeconds
