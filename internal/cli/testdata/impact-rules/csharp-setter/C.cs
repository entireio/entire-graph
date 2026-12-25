namespace Shop
{
    public class C
    {
        public const int value = 1;

        // A getter has no implicit value: it reads the constant.
        public int Read { get { return value; } }

        // A setter's value is its implicit parameter.
        public int Write { set { System.Console.WriteLine(value); } }
    }
}
