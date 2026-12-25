package p;

class Outer {
    static final int LIMIT = 9;

    // An interface constant, which the tree shows though it is no symbol.
    interface I0 {
        int LIMIT = 1;
    }

    interface I1 extends I0 {}

    interface I2 extends I0 {}

    class D implements I1, I2 {
        int read() { return LIMIT; }
    }

    // E reaches I0 only through I2, which D's walk visited second.
    class E implements I2 {
        int read() { return LIMIT; }
    }

    class F {
        int read() { return LIMIT; }
    }
}
