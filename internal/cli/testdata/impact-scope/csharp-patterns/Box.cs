using System;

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

    public class Box
    {
        public const int Limit = 3;

        // Each form declares a Limit that the bare read names.
        public int IsType(object o) { if (o is int Limit) { return Limit; } return 0; }
        public int IsVar(object o) { if (o is var Limit) { return (int)Limit; } return 0; }
        public int Recursive(object o) { if (o is Other { Max: 1 } Limit) { return Limit.Max; } return 0; }
        public int Positional(object o) { if (o is (int Limit, int _)) { return Limit; } return 0; }
        public int OutVar() { Try(out var Limit); return Limit; }
        public int OutTyped() { Try(out int Limit); return Limit; }
        public int Deconstruct((int, int) t) { var (Limit, b) = t; return Limit + b; }
        public int TupleExpression((int, int) t) { (var Limit, int b) = t; return Limit + b; }
        public int Arm(object o) { return o switch { int Limit => Limit, _ => 0 }; }

        // These read the constant.
        public int Plain() { return Limit; }
        public int OtherArm(object o) { return o switch { int Limit => 0, _ => Limit }; }

        private static void Try(out int value) { value = 1; }
    }

    public class Receivers
    {
        // Each form declares a Customer value; Customer.Max reads its field.
        public int OutVar() { Make(out Other Customer); return Customer.Max; }
        public int Recursive(object o) { if (o is Other { } Customer) { return Customer.Max; } return 0; }
        public int Deconstruct((Other, int) pair) { var (Customer, n) = pair; return Customer.Max + n; }
        public int Arm(object o) { return o switch { Other Customer => Customer.Max, _ => 0 }; }

        // This reads the constant.
        public int Plain() { return Customer.Max; }

        private static void Make(out Other value) { value = new Other(); }
    }
}
