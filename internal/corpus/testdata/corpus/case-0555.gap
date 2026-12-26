P has two overloads Banner(int) and Banner(int, string). OneArg calls
Banner(1), but the output resolves it to the two-argument overload (sig
be10ba61...). It should target the one-argument Banner (sig f5bb8ca8...);
TwoArgs -> two-argument overload is correct.

check: shows CALLS C#:A.cs:method:P.OneArg -> C#:A.cs:method:P.Banner#sig:be10ba61b0ae005d
check: lacks CALLS C#:A.cs:method:P.OneArg -> C#:A.cs:method:P.Banner#sig:f5bb8ca8046d0de2
