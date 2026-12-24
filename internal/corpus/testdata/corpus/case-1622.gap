A3 renders <Écran/> imported from ./Widget, but there is no CALLS edge A3 ->
Widget.tsx:function:Écran. A1, A2, A4, A5, A6 and A7 all get edges. The non-
ASCII component name is dropped; correct output would include the edge.

check: lacks CALLS TypeScript:src/App.tsx:function:A3 -> TypeScript:src/Widget.tsx:function:Écran
