def parameter_scope(puts)
  Kernel.puts <<'A'
end
A
end
puts <<'B'
def hidden; end
B
