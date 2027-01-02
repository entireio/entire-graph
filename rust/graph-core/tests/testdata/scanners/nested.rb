def make_nested
  puts <<OUT
#{String(<<IN)}
word
IN
OUT
end
def run_nested
  make_nested()
end
run_nested()
