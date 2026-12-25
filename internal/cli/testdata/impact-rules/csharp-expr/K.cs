namespace Shop
{
    public class Holder
    {
        public int Limit;
    }

    public class K
    {
        public const int Limit = 1;

        // A named argument and an initializer member name no constant.
        public void Named() { F(Limit: 2); }
        public object Init() { return new Holder { Limit = 2 }; }
        public object Anon() { return new { Limit = 2 }; }

        public int Plain() { return Limit; }

        private static void F(int Limit) {}
    }
}
