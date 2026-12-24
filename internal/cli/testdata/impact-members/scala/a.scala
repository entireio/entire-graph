class Customer
class Order {
  var buyer: Customer = null
  val others: List[Customer] = Nil
}
case class Line(item: Customer, qty: Int)
