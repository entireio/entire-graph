class Base {
    void finish() {}
}

class Step extends Base {
    void run() {}
    void run(int count) {}
}

class Failure extends Exception {
    void report() {}
}
