pub mod order;
pub mod other;

pub struct Customer;

pub mod models {
    pub use crate::other::Buyer as Customer;
}
