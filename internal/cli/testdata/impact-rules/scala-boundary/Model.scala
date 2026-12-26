class Customer

class Account

// A method declared after a field on one line uses Customer; the holder
// holds only its fields' types.
abstract class Holder {
  val size: Int; def use(c: Customer): Unit
  val account: Account
}
