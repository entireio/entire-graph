pub mod model;
pub mod other;

pub struct Customer;

// A path names a type of the module its prefix names.
pub struct Order(other::Customer);

pub struct Local(Customer);

pub struct Account {
    pub buyer: crate::model::Buyer,
}
