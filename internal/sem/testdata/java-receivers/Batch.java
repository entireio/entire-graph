class Batch extends Step {
    void each(Step[] steps) {
        for (Step item : steps) item.run();
    }

    void handle() {
        try {
            throw new Failure();
        } catch (Failure issue) {
            issue.report();
        }
    }

    void first(Step... steps) {
        steps[0].run(2);
        steps[0].finish();
    }

    void run() {
        super.run();
    }
}
