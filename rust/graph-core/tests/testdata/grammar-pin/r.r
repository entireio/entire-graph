# Valid R constructs that the pinned grammar must keep.
# pin: function add
# pin: function make_ledger
# pin: function square
make_ledger <- function(total = 0) {
  list(total = total)
}

add <- function(ledger, amount) {
  ledger$total <- ledger$total + amount
  ledger
}

square = function(x) x^2

setClass("Point", representation(x = "numeric"))
