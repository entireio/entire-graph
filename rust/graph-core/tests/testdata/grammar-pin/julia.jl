# Valid Julia constructs that the pinned grammar must keep.
# pin: method Pin.add
# pin: method Pin.area
# pin: method Pin.twice
# pin: module Pin
# pin: struct Circle
# pin: struct Counter
# pin: type Shape
module Pin

abstract type Shape end

struct Circle <: Shape
    r::Float64
end

mutable struct Counter
    n::Int
end

area(c::Circle) = 3.14 * c.r^2

function add(x::T, y::T) where {T<:Number}
    return x + y
end

macro twice(ex)
    return :($(esc(ex)); $(esc(ex)))
end

const LIMIT = 3

end
