# Valid Elixir constructs that the pinned grammar must keep.
# pin: method Pin.Ledger.add
# pin: method Pin.Ledger.helper
# pin: module Pin.Ledger
defmodule Pin.Ledger do
  @moduledoc "Ledger."
  defstruct total: 0

  @spec add(t, integer) :: t when t: %__MODULE__{}
  def add(%__MODULE__{} = ledger, amount) when amount > 0 do
    %{ledger | total: ledger.total + amount}
  end

  defp helper(x), do: x

  defmacro unless(c, do: block) do
    quote do: if(!unquote(c), do: unquote(block))
  end
end

defprotocol Pin.Shape do
  def area(shape)
end
