% Post one entry
l = open_ledger();
l.post(3);

function l = open_ledger()
l = Ledger();
end
