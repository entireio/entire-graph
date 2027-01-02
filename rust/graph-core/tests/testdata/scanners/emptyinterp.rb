def make_emptyinterp
  puts <<""
#{1}
def hidden; end

end
def run_emptyinterp
  make_emptyinterp()
end
run_emptyinterp()
