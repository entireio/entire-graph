using System;
using System.Collections.Generic;

namespace Shop
{
    public class Customer
    {
        public const int Max = 3;
    }

    public class Other
    {
        public int Max;
    }

    public class Tupled
    {
        public (int Customer, int Count) Pair;
    }

    public class Listed
    {
        public List<Customer> All { get; set; }
    }

    public class Readers
    {
        public int Param(Other Customer) { return Customer.Max; }
        public int Local() { Other Customer = new Other(); return Customer.Max; }
        public int Pattern(object o) { if (o is Other Customer) { return Customer.Max; } return 0; }
        public int Lambda() { Func<Other, int> f = Customer => Customer.Max; return f(null); }
        public int Plain() { return Customer.Max; }
    }

    public class WithField
    {
        private Other Customer;
        public int Read() { return Customer.Max; }
    }

    public class SameType
    {
        public Customer Customer { get; set; }
        public int Read() { return Customer.Max; }
    }
}
