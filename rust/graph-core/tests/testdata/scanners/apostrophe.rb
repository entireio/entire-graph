def make_apostrophe
  puts <<'A'
don't
A
  out = []
  out <<'x'
  puts <<'B'
def hidden; end
B
  out <<'y'
  p out
end
def run_apostrophe
  make_apostrophe()
end
run_apostrophe()
