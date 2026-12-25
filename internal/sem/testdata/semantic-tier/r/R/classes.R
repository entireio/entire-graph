setClass("Circle", contains = "Shape", slots = c(r = "numeric"))

setGeneric("area", function(shape) standardGeneric("area"))

setMethod("area", "Circle", function(shape) shape@r^2)

(function(x) x * 2) -> twice

function(y) y -> not_a_function
