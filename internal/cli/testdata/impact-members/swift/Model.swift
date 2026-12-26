struct Customer {
    var name: String
}

let maxItems = 10

struct Order {
    var buyer: Customer
    var others: [Customer]

    func limit() -> Int {
        return maxItems
    }
}
