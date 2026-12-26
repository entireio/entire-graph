package p;

class Outer {
    static final int LIMIT = 3;

    // Only the innermost type's own constant is resolved, so no nested type
    // below reads Outer's LIMIT.
    class Inner {
        int LIMIT;
        int read() { return LIMIT; }
    }

    // Inherited: no edge.
    class Derived extends Base {
        int read() { return LIMIT; }
    }

    // Outer's constant: no edge.
    class Method {
        int LIMIT() { return 0; }
        int read() { return LIMIT; }
    }

    class Free {
        int read() { return LIMIT; }
    }

    // Own reads its own constant, not Outer's.
    class Own {
        static final int LIMIT = 4;
        int read() { return LIMIT; }
    }

    // Outer's constant behind a base type: no edge.
    class FromMethodBase extends MethodBase {
        int read() { return LIMIT; }
    }
}
