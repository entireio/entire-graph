<?php
namespace Shop;

#[Audited]
class Order
{
    private Customer $buyer;

    #[Audited]
    public function limit($x): int
    {
        if ($x instanceof Customer) {
            return Customer::MAX;
        }
        try {
            $name = Customer::class;
        } catch (NotFound $e) {
            return 0;
        }
        return 1;
    }
}
