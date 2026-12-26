# Valid Zsh constructs that the pinned grammar must keep.
# pin: function setup
# pin: function teardown
setup() {
  local -a items=(a b c)
  print -l ${items}
}

function teardown {
  setup
}
