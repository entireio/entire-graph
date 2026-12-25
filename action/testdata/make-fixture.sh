#!/usr/bin/env bash
# Builds the fixture pull request the action's test runs against, in DIR:
#   base      Target(a) with six production callers, and an uncalled Lonely
#   push 1    re-signs Target: HIGH risk, six graph dependents
#   push 2    restores Target and edits Lonely's body: LOW risk, none
# Prints base=, push1= and push2= lines for GITHUB_OUTPUT. HEAD is left at push 1.
set -euo pipefail
dir=${1:?usage: make-fixture.sh DIR}
mkdir -p "$dir"
cd "$dir"
git init -q -b main
git config user.name "Entire Graph Fixture"
git config user.email "fixture@example.invalid"
git config commit.gpgsign false

target_v1='package main

func Target(a int) int { return a }
'
lonely_v1='package main

func Lonely() int { return 1 }
'
printf '%s' "$target_v1" > target.go
printf '%s' "$lonely_v1" > lonely.go
{
  printf 'package main\n'
  for i in 0 1 2 3 4 5; do
    printf '\nfunc Use%d() int { return Target(%d) }\n' "$i" "$i"
  done
} > use.go
git add .
git commit -q -m base
base=$(git rev-parse HEAD)

git checkout -q -b pr
printf 'package main\n\nfunc Target(a, b int) int { return a + b }\n' > target.go
git commit -q -am "push 1: re-sign Target"
push1=$(git rev-parse HEAD)

printf '%s' "$target_v1" > target.go
printf 'package main\n\nfunc Lonely() int { return 2 }\n' > lonely.go
git commit -q -am "push 2: restore Target, edit Lonely"
push2=$(git rev-parse HEAD)

git checkout -q "$push1"
printf 'base=%s\npush1=%s\npush2=%s\n' "$base" "$push1" "$push2"
