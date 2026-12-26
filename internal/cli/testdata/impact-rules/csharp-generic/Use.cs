namespace Other
{
    public class Widget {}
}

namespace App
{
    public class Widget {}

    public class Box
    {
        public T Make<T>() { return default(T); }
        public object Qualified() { return Make<Other.Widget>(); }
        public object Local() { return Make<Widget>(); }
    }
}
