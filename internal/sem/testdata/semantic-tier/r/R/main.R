library(methods)
source("R/classes.R")

run <- function() {
  shape <- new("Circle", r = 2)
  twice(area(shape))
}
