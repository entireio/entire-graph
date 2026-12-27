pub struct Customer;
pub struct Invoice;

// Comments and attribute strings in a payload name no type.
pub struct Order(/* Customer */ i32, Invoice);
pub struct Tagged(#[doc = "Customer"] u8);

pub enum Event {
    // Customer
    Paid(Invoice),
    Held(Customer),
}
