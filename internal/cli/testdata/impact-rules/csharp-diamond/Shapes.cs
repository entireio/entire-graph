namespace Shop
{
    public interface I0
    {
        const int Limit = 1;
    }

    public interface I1 : I0 {}

    public interface I2 : I0 {}

    public interface D : I1, I2
    {
        int Read() { return Limit; }
    }

    // E reaches I0 only through I2, which D's walk visited second.
    public interface E : I2
    {
        int Read() { return Limit; }
    }

    // A class does not inherit an interface constant as a simple name.
    public class F : I2
    {
        public int Limit = 2;
        public int Read() { return Limit; }
    }
}
