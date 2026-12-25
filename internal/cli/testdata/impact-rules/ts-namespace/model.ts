export class Customer {}

namespace Other {
  export class Customer {}
}

export class Account {}

// A path through a local namespace is not resolved: no edge to either
// Customer.
export class Order {
  buyer: Other.Customer;
}

export class Plain {
  account: Account;
}
