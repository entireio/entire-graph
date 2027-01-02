def make_receiver
  $stdout.puts <<'MARK'
def hidden; end
MARK
end
def run_receiver
  make_receiver()
end
run_receiver()
