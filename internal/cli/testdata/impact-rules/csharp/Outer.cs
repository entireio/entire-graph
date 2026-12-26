namespace Shop
{
    public class Base
    {
        public int Limit;
    }

    public class Outer
    {
        public const int Limit = 3;

        public class Inner
        {
            public int Limit;
            public int Read() { return Limit; }
        }

        public class Prop
        {
            public int Limit { get; set; }
            public int Read() { return Limit; }
        }

        // The innermost type declares no Limit constant, as for every nested
        // type here: no edge.
        public class Method
        {
            public int Limit() { return 0; }
            public int Read() { return Limit(); }
        }

        public class Derived : Base
        {
            public int Read() { return Limit; }
        }

        public class Free
        {
            public int Read() { return Limit; }
        }

        // An outer constant is not resolved: no edge.
        public class Nested
        {
            public class Limit {}
            public object Read() { return Limit.Equals(null); }
        }
    }
}
