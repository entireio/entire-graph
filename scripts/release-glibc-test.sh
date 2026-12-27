#!/bin/sh
# Check scripts/release-glibc.sh against sample objdump -T output in both
# formats: parenthesized versions (newer binutils, LLVM) and bare versions
# (older binutils, such as the Rocky Linux 8 build container's).
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The fake objdump prints the file named by its last argument.
cat > "$work/objdump" <<'FAKE'
#!/bin/sh
for last; do :; done
cat "$last"
FAKE
chmod +x "$work/objdump"

# sample <name> <format: new|old> <strong version> [<weak version>]
sample() {
	if [ "$2" = new ]; then strong="(GLIBC_$3)"; weak="(GLIBC_${4:-2.2.5})"; else strong=" GLIBC_$3 "; weak=" GLIBC_${4:-2.2.5} "; fi
	{
		printf '\n%s:     file format elf64-x86-64\n\nDYNAMIC SYMBOL TABLE:\n' "$1"
		printf '0000000000000000      DF *UND*\t0000000000000000 %s pthread_create\n' "$strong"
		printf '0000000000000000      DF *UND*\t0000000000000000 (GLIBC_2.2.5) malloc\n'
		printf '0000000000000000  w   DF *UND*\t0000000000000000 %s pidfd_spawnp\n' "$weak"
		printf '0000000000000000  w   D  *UND*\t0000000000000000              __gmon_start__\n'
	} > "$work/$1"
}

failures=0
# expect <pass|fail> <name> [<minimum>]
expect() {
	if OBJDUMP="$work/objdump" sh "$script_dir/release-glibc.sh" "${3:-2.28}" "$work/$2" >"$work/out" 2>&1; then
		got=pass
	else
		got=fail
	fi
	if [ "$got" != "$1" ]; then
		printf 'release-glibc test: %s: expected %s, got %s\n' "$2" "$1" "$got" >&2
		cat "$work/out" >&2
		failures=$((failures + 1))
	fi
}

for format in new old; do
	sample "at-minimum-$format" "$format" 2.28
	expect pass "at-minimum-$format"
	sample "strong-above-$format" "$format" 2.29
	expect fail "strong-above-$format"
	# A weak reference to a newer version is allowed; a strong one above
	# the minimum is not, even next to it.
	sample "weak-above-$format" "$format" 2.17 2.39
	expect pass "weak-above-$format"
	sample "both-above-$format" "$format" 2.29 2.39
	expect fail "both-above-$format"
	# Versions compare numerically: 2.3 is older than 2.28.
	sample "numeric-$format" "$format" 2.3
	expect pass "numeric-$format"
done
# No versions at all means the output could not be read.
printf '\nunversioned:     file format elf64-x86-64\n\nDYNAMIC SYMBOL TABLE:\n' > "$work/unversioned"
expect fail unversioned

if [ "$failures" -ne 0 ]; then
	exit 1
fi
echo "release-glibc test: all cases passed"
