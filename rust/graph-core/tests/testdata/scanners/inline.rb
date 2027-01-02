def make_inline
  puts <<E
#{1}E
def fake; end
E
end
def run_inline
  make_inline()
end
run_inline()
