def make_leadindent
  puts <<~" END"
def fictive; end
  END
end
def run_leadindent
  make_leadindent()
end
run_leadindent()
