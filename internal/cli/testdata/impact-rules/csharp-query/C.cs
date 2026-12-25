using System.Linq;

namespace Shop
{
    public class C
    {
        public const int Limit = 1;

        // A query's range variable is its own.
        public object Query(int[] xs) { return from Limit in xs select Limit; }

        public int Plain() { return Limit; }
    }
}
