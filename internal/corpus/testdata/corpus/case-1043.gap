Other.a (Alpha::Base.call) and Other.b (Beta::Base.call) both resolve to the
same Alpha Base.call target; Other.b should point to the Base.call inside
module Beta (the #2 symbol). Other.c calls ActiveRecord::Base.call, which is
external, but it is also resolved to the local Alpha Base.call.
