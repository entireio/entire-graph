In core.clj, shadow takes a parameter named helper and calls (helper 1), yet
CALLS shadow -> util.clj helper is emitted. Likewise let-shadow binds local-fn
in a let and calls it, but CALLS let-shadow -> core.clj local-fn is emitted
although the let binding shadows the defn. Correct output would not link calls
on locally bound names (parameter helper, let-bound local-fn) to the top-level
definitions.

check: shows CALLS Clojure:src/app/core.clj:function:shadow -> Clojure:src/app/util.clj:function:helper
check: shows CALLS Clojure:src/app/core.clj:function:let-shadow -> Clojure:src/app/core.clj:function:local-fn
