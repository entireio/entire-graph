package p;

class Outer {
    static final int LIMIT = 9;

    // An interface constant. An outer or inherited constant is not
    // resolved, so D, E and F read no Outer constant.
    interface I0 {
        int LIMIT = 1;
    }

    interface I1 extends I0 {}

    interface I2 extends I0 {}

    class D implements I1, I2 {
        int read() { return LIMIT; }
    }

    // Inherited through I2: not resolved, no edge.
    class E implements I2 {
        int read() { return LIMIT; }
    }

    class F {
        int read() { return LIMIT; }
    }
}
