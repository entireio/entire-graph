module App.Use

open Geo

type Disc() =
    inherit Base()
    override this.Area() = 1.0
    interface IDescribe with
        member this.Describe() = "disc"

let make () = Circle 1.0

let makeSquare () = Shape.Square 2.0

let size s =
    match s with
    | Circle r -> r
    | Square x -> x
