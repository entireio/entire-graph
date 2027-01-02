puts = []
class Real
Kernel.puts <<'A'
end
A
puts <<'B'
def hidden; end
class Ghost
B
end
