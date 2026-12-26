classdef Ledger < Base
  properties
    Total = 0
  end
  methods
    function post(obj, v)
      obj.Total = obj.Total + double(v);
      obj.audit(v);
    end
  end
end
