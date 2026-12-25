package shop;

import java.util.Map;
import java.util.function.ToIntFunction;

class Customer {
    static final int MAX = 3;
}

class Other {
    int MAX;
}

class Holder {
    @Deprecated Map<String, Customer> byId;
}

class Readers {
    int param(Other Customer) { return Customer.MAX; }
    int local() { Other Customer = new Other(); return Customer.MAX; }
    int pattern(Object o) { if (o instanceof Other Customer) { return Customer.MAX; } return 0; }
    int lambda() { ToIntFunction<Other> f = Customer -> Customer.MAX; return f.applyAsInt(null); }
    int plain() { return Customer.MAX; }
}

class WithField {
    Other Customer;
    int read() { return Customer.MAX; }
}

class SameType {
    Customer Customer;
    int read() { return Customer.MAX; }
}
