use crate::customer::{Customer, MAX_ITEMS};

pub struct Order {
    pub buyer: Customer,
    pub others: Vec<Customer>,
}

pub fn limit() -> usize {
    MAX_ITEMS
}
