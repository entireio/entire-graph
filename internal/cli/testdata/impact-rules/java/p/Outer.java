package p;

class Outer {
    static final int LIMIT = 3;

    // A nearer field named LIMIT is what a bare LIMIT reads.
    class Inner {
        int LIMIT;
        int read() { return LIMIT; }
    }

    // An inherited field counts too.
    class Derived extends Base {
        int read() { return LIMIT; }
    }

    // A method of that name does not: fields and methods are apart in Java.
    class Method {
        int LIMIT() { return 0; }
        int read() { return LIMIT; }
    }

    class Free {
        int read() { return LIMIT; }
    }

    // A nearer constant of that name is the one read.
    class Own {
        static final int LIMIT = 4;
        int read() { return LIMIT; }
    }

    // A base whose LIMIT is a method does not stop the walk.
    class FromMethodBase extends MethodBase {
        int read() { return LIMIT; }
    }
}
