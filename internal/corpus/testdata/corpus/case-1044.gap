Other.work calls ActiveRecord::Base.transaction (external namespace) but gets
a CALLS edge to the local Thing::Base.transaction. Only Other.ctl, which calls
Thing::Base.transaction, should have that edge.
