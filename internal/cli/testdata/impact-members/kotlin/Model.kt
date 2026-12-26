package shop

class Customer(val name: String)

class Order {
    val buyer: Customer? = null
    var others: List<Customer> = emptyList()
}

const val MAX_ITEMS = 10

fun limit(): Int = MAX_ITEMS
