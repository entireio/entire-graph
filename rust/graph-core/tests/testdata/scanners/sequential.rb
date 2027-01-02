def make_sequential
puts <<'A'
puts = []
A
puts <<'B'
def hidden; end
B
end
def run_sequential
  make_sequential()
end
run_sequential()
