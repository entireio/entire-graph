def make_empty
  puts <<""
def fake() end

end
def run_empty
  make_empty()
end
run_empty()
