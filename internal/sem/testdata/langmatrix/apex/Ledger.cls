public with sharing class Ledger extends LedgerBase implements Book {
    public enum State { OPEN, CLOSED }
    public Decimal Total { get; private set; }

    public void add(Decimal amount) {
        Total += amount;
    }
}
