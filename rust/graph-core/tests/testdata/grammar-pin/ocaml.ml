(* Valid OCaml constructs that the pinned grammar must keep. *)
(* pin: class counter *)
(* pin: function area *)
(* pin: function fact *)
(* pin: method Ledger.add *)
(* pin: method counter.incr *)
(* pin: module Ledger *)
(* pin: type point *)
(* pin: type shape *)
type shape =
  | Circle of float
  | Square of float

type point = { x : int; y : int }

module Ledger = struct
  let add x y = x + y
end

module type SHAPE = sig
  val area : shape -> float
end

let area = function
  | Circle r -> 3.14 *. r *. r
  | Square s -> s *. s

let rec fact n = if n <= 1 then 1 else n * fact (n - 1)

class counter = object
  val mutable n = 0
  method incr = n <- n + 1
end
