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

    // Inherited through I2: no edge from this change, as on main.
    public interface E : I2
    {
        int Read() { return Limit; }
    }

    // F reads its own field, not a constant.
    public class F : I2
    {
        public int Limit = 2;
        public int Read() { return Limit; }
    }
}
