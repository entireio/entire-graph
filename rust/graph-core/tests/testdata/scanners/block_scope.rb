def block_scope
  [[]].each do |puts|
    Kernel.puts <<'A'
end
A
    puts <<'end'
  end
  puts <<'B'
def hidden; end
B
end
