pub mod other;

pub struct Customer;

// A path whose root is no use binding is not resolved: no edge.
pub struct Order(other::Customer);

pub struct Local(Customer);
