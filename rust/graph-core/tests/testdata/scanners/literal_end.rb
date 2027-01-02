puts = []
def real
Kernel.puts <<'A'
end
A
puts <<'B'
def hidden; end
def resumed
B
end
