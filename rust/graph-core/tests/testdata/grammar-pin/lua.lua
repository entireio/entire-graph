-- Valid Lua constructs that the pinned grammar must keep.
-- pin: function Ledger.add
-- pin: function Ledger.new
-- pin: function helper
local Ledger = {}
Ledger.__index = Ledger

function Ledger.new(total)
  return setmetatable({ total = total or 0 }, Ledger)
end

function Ledger:add(amount)
  self.total = self.total + amount
  return self
end

local function helper(x)
  return x
end

return Ledger
