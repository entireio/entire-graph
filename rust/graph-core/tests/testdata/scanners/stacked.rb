def make_stacked
puts <<'A', <<'B'
puts = []
A
puts = []
B
puts <<'C'
def hidden; end
C
end
def run_stacked
  make_stacked()
end
run_stacked()
