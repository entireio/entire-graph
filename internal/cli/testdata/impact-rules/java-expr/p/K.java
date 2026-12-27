package p;

class K {
    static final int LIMIT = 1;

    // Neither a label nor a method of that name reads the constant.
    int label() { LIMIT: for (;;) { break LIMIT; } return 0; }
    int call() { return LIMIT(); }
    int LIMIT() { return 0; }

    int plain() { return LIMIT; }
}
