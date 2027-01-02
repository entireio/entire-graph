def recovered_loop(puts)
  Kernel.puts <<'A'
def bogus
A
  return if false
  while false do
    break
  end
end
puts <<'B'
def hidden; end
B
recovered_loop([])
