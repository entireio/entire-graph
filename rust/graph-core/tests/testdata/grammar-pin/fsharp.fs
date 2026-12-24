// Valid F# constructs that the pinned grammar must keep.
// pin: function add
// pin: function area
// pin: function fetch
// pin: method Account.Describe
// pin: method Account.Owner
// pin: module Pin.Ledger
// pin: type Account
// pin: type Point
// pin: type Shape
module Pin.Ledger

type Shape =
    | Circle of radius: float
    | Square of side: float

type Point = { X: int; Y: int }

type Account(owner: string) =
    member _.Owner = owner
    member this.Describe() = sprintf "%s" this.Owner

let area shape =
    match shape with
    | Circle r -> 3.14 * r * r
    | Square s -> s * s

let add x y = x + y

let fetch () = async { return 1 }
