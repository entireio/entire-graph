# Targeted native binding checks

Use the same preinstalled offline images as the phase 2 compiler checks, plus local Clang and Swift. The collector runs synthetic sources only and saves the original compiler output, inputs and three full working-tree snapshots to a private directory. Use a fresh output directory for each run.

```sh
python3 -B tools/phase2/families/native/collect.py --bin-dir "$BIN" --image-prefix "$TAG" --out "$OUT"
python3 -B tools/phase2/families/native/compare.py --out "$OUT"
```

Both commands accept repeated `--language`. To compare another binary without rerunning the same compiler, collect to a new directory with `--snapshots-only` and pass `--reference "$OUT"` to the comparison. The comparison requires identical synthetic sources, checks caller and target declaration locations including duplicate endpoints, and reports raw digest equality separately. Its exit status requires a stable baseline and exact agreement of the routed projection with the reference.

Apex checks a parser-qualified static call and unique same-name method in the type file located by Apex LS. QML uses runtime stack traces, Dart VM static-call instructions, and Blood a caller index. The Objective-C and Objective-C++ examples request direct dispatch. Rattle checks front-end MIR only. These focused examples do not establish full semantic coverage.
