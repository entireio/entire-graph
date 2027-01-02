def make_mixed
out = []
puts <<'A'
puts = []
A
out <<'end'
puts <<'B'
def hidden; end
B
p out
end
def run_mixed
  make_mixed()
end
run_mixed()
