public class Handler {
    public static void applyChanges(List<Account> records) {
        Ledger ledger = new Ledger();
        ledger.add(records.size());
    }
}
