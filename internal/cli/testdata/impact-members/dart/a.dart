class Customer {}
class Order {
  Customer buyer;
  final List<Customer> others = [];
  Order(this.buyer);
}
