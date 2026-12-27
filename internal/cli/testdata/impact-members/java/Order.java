package shop;

import java.util.List;

@Audited
public class Order {
    private Customer buyer;
    private List<Customer> others;

    @Audited
    public int limit() {
        return Customer.MAX;
    }
}
