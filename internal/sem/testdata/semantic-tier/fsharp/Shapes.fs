namespace Geo

type Shape =
    | Circle of float
    | Square of side: float

[<AbstractClass>]
type Base() =
    abstract member Area : unit -> float

type IDescribe =
    abstract member Describe : unit -> string
