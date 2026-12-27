-- Valid Luau constructs, read through the projection onto Lua.
-- pin: function Stack.new
-- pin: function Stack.push
-- pin: function Stack.pop
-- pin: function helper
--!strict
type Callback<T> = (value: T, index: number) -> string?
export type Shape = { kind: "circle", radius: number } | { kind: "square", side: number }
local Stack = {}
Stack.__index = Stack
function Stack.new<T>(...: T): Stack<T>
  local self = setmetatable({ items = {...} :: {T} }, Stack)
  return self
end
function Stack:push(value: any, cb: Callback<any>?): ()
  table.insert(self.items, value)
end
function Stack:pop(): (any, boolean)
  local n: number = #self.items
  local a: number, b: string = 1, "x"
  for i = 1, 3 do n -= i end
  for k: string, v: any in pairs(self) do
    if k == "items" then continue end
  end
  while n > 0 do n //= 2; if n == 1 then continue end end
  repeat n ..= "" until true
  local kind = if n > 10 then "big" elseif n > 5 then "mid" else "small"
  local label = `top \{literal} {self.items[n]} of {#self.items}`
  return table.remove(self.items), typeof(n) == "number"
end
local make = function<T>(x: T): T return x end
local t = {
  f = function(self, x: number): number return x * 2 end,
}

local function helper<T>(v: T): T
  return v
end
return Stack
