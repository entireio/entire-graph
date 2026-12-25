package p;

class Outer {
    static final int LIMIT = 9;

    // An interface constant; D, E and F read no Outer constant from this
    // change, as on main.
    interface I0 {
        int LIMIT = 1;
    }

    interface I1 extends I0 {}

    interface I2 extends I0 {}

    class D implements I1, I2 {
        int read() { return LIMIT; }
    }

    // Inherited through I2: no edge from this change.
    class E implements I2 {
        int read() { return LIMIT; }
    }

    class F {
        int read() { return LIMIT; }
    }
}
