def make_twice
  out = +""
  out <<'text'
  out <<"more"
  puts out
end
def run_twice
  make_twice()
end
run_twice()
