def make_shadow(puts)
  puts <<'end'
end
def run_shadow
  make_shadow([])
  puts <<'END'
def hidden; end
END
end
run_shadow()
