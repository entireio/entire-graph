#!/bin/sh
# Run from the repository root with a local Angular 19.0.0 Git checkout.
set -eu
repo=${1:?Pass the absolute path to the Angular checkout}
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_NO_LAZY_FETCH=1 GIT_NO_REPLACE_OBJECTS=1
test "$(git -C "$repo" rev-parse 'HEAD^{tree}')" = 56b4155f9c05f07ae8d98b5fb0fc4ee44e284548 || {
    echo 'Unexpected Angular tree' >&2
    exit 1
}
work=$(mktemp -d)
echo "Results and scratch builds in $work" >&2
driver=bench/rust-production
spike=bench/rust-standalone
prof=$spike/profile
rust="$spike/target/release/standalone-graph"
ref="$work/reference"
go build -buildvcs=false -o "$work/go" "$driver/snapshot.go"
cargo build --manifest-path "$spike/Cargo.toml" --locked --release --offline
"$work/go" "$repo" > "$ref"
"$rust" "$repo" > "$work/out"
cmp "$ref" "$work/out"

python3 -B "$prof/go_profile.py" "$work/pprof"
PROF="$work/base" "$work/pprof/profile" "$repo" > "$work/out" 2> "$work/alloc.log"
cmp "$ref" "$work/out"
for order in cum flat; do
    go tool pprof -top "-$order" -nodecount=60 "$work/pprof/profile" "$work/base.cpu" > "$work/$order.txt"
done
go tool pprof -top -alloc_space -nodecount=60 "$work/pprof/profile" "$work/base.mem" > "$work/alloc.txt"
python3 -B "$prof/rust_stages.py" "$work/rprof" "$repo" "$ref"

profile_go() {
    dest="$work/stages-$1"
    shift
    python3 -B "$prof/controls.py" "$dest" --no-build --counts "$@"
    python3 -B "$prof/go_stages.py" "$dest/build" --overlay "$dest/overlay.json"
    "$dest/build/stages" "$repo" > "$work/out" 2> "$dest/stages.log"
    cmp "$ref" "$work/out"
}

python3 -B "$driver/build.py" "$work/walk" syntax
python3 -B "$prof/controls.py" "$work/cached" --retain
python3 -B "$prof/controls.py" "$work/routes" --retain --routes
set -- --retain --routes --constants --exports --imports
python3 -B "$prof/controls.py" "$work/indexed" "$@"
python3 -B "$prof/controls.py" "$work/walker" "$@" --overlay "$work/walk/overlay.json"
profile_go go
profile_go indexed "$@"

# Require identical handler registration before timing the controls.
fixture="$work/route-fixture"
git init -q "$fixture"
cp "$prof/route-fixture.js" "$fixture/server.js"
git -C "$fixture" add server.js
git -C "$fixture" -c user.name=Benchmark -c user.email=bench@example.invalid commit -qm fixture
"$work/go" "$fixture" > "$work/go-fixture"
for variant in cached routes indexed walker; do
    "$work/$variant/run" "$fixture" > "$work/$variant/fixture"
    cmp "$work/go-fixture" "$work/$variant/fixture"
done
"$rust" "$fixture" > "$work/rust-fixture"
if ! cmp -s "$work/go-fixture" "$work/rust-fixture"; then
    echo "Rust fixture differs. Inspect $work/go-fixture and $work/rust-fixture" >&2
    exit 1
fi

python3 -B "$prof/measure.py" "$repo" "$ref" rust="$rust" indexed="$work/indexed/run" \
    walker="$work/walker/run" routes="$work/routes/run" cached="$work/cached/run" \
    go="$work/go" > "$work/timed.jsonl"
python3 -B "$prof/measure.py" "$repo" "$ref" rust="$rust" walker="$work/walker/run" \
    indexed="$work/indexed/run" >> "$work/timed.jsonl"
cat "$work/timed.jsonl"

# Profile the two walkers separately to count calls across the native boundary.
for variant in indexed walker; do
    dest="$work/$variant/pprof"
    python3 -B "$prof/go_profile.py" "$dest" --overlay "$work/$variant/overlay.json"
    PROF="$dest/base" "$dest/profile" "$repo" > "$work/out" 2> "$dest/log"
    cmp "$ref" "$work/out"
    go tool pprof -top -cum -nodecount=60 "$dest/profile" "$dest/base.cpu" > "$dest/cumulative"
    go tool pprof -top -alloc_space -nodecount=20 "$dest/profile" "$dest/base.mem" > "$dest/alloc"
done
