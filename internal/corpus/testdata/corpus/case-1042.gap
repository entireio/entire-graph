Other.work calls ActiveRecord::Base.transaction and Other.more calls
ActiveJob::Base.default_queue_name, yet both are linked by CALLS edges to the
unrelated local Thing::Base methods (transaction, default_queue_name). Those
namespaces are external and not defined in the fixture, so only Other.ok
(Thing::Base.call) should resolve to the local class.

check: shows CALLS Ruby:app/models/other.rb:method:Other.work -> Ruby:app/services/thing.rb:method:Base.transaction
check: shows CALLS Ruby:app/models/other.rb:method:Other.more -> Ruby:app/services/thing.rb:method:Base.default_queue_name
