// Command mergebasecompare compares the graph records two builds give on the
// fixture corpus: the build of a change's merge base and the build of the
// change itself. It fails when a symbol or relation the merge base records is
// absent at the head, unless the change lists that record, with a reason, in
// the intended-removals file. See README.md in this directory.
//
// Both builds are driven through their own `entire-graph snapshot` command,
// the schema 1.x contract, so the merge base needs no part of this tool.
//
//	mergebasecompare collect --base-graph B --base-core B' --head-graph H --head-core H' \
//	    --base-src DIR --head-src DIR [--shard I/N] [--jobs N] --out shard.json
//	mergebasecompare report [--intended-base FILE] [--intended-head FILE] \
//	    [--summary FILE] shard.json...
//	mergebasecompare run    (collect flags without --shard/--out, report flags)
//	mergebasecompare check-work (exit 2 when run would refuse its default scratch directory)
//
// Exit status: 0 when nothing blocks, 1 when an unlisted symbol or relation was
// removed, 2 when the comparison itself could not run.
package main

import (
	"fmt"
	"os"
)

func main() {
	os.Exit(run(os.Args[1:]))
}

func run(args []string) int {
	if len(args) == 0 {
		fmt.Fprintln(os.Stderr, "usage: mergebasecompare collect|report|run|check-work [flags]")
		return 2
	}
	var err error
	code := 0
	switch args[0] {
	case "collect":
		err = collectCommand(args[1:])
	case "report":
		code, err = reportCommand(args[1:])
	case "run":
		code, err = runCommand(args[1:])
	case "check-work":
		err = checkWorkCommand(args[1:])
	default:
		err = fmt.Errorf("unknown command %q: want collect, report, run or check-work", args[0])
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, "mergebasecompare:", err)
		return 2
	}
	return code
}
