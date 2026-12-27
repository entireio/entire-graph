class Buyer {}

class Invoice {}

// A comment in a case payload names no type.
enum Event {
    case paid(/* Buyer */ Int)
    case billed(Invoice)
}
