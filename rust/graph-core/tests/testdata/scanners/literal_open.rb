puts = []
def literal_open
  Kernel.puts <<'A'
def bogus
A
  puts <<'B'
def hidden; end
B
end
