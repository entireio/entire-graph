package cli

import (
	"bytes"
	"context"
	"fmt"
	"strconv"

	"github.com/entireio/entire-graph/internal/termsafe"
)

// neighbors and impact accept --symbol more than once. Each name is answered
// as its own lookup, exactly as a call with that one --symbol would answer it,
// and the answers are written in order: JSON as one object per line (as def
// writes several names), text under a "== name ==" header per name.
// --max-context-bytes stays the budget of the whole call, shared evenly.

// runPerSymbol runs command once per --symbol in args, or once when there are
// fewer than two. defaultFormat is the command's --format when none is given.
func runPerSymbol(ctx context.Context, opts Options, args []string, command, defaultFormat string, run func(context.Context, Options, []string) error) error {
	spec, _ := commandArgSpecFor(command)
	var symbols, rest []string
	budget, budgetGiven := 0, false
	format := defaultFormat
	for index := 0; index < len(args); index++ {
		arg := args[index]
		if arg == "--" {
			rest = append(rest, args[index:]...)
			break
		}
		if !containsFlag(spec.values, arg) || index+1 >= len(args) {
			rest = append(rest, arg)
			continue
		}
		value := args[index+1]
		index++
		switch arg {
		case "--symbol":
			symbols = append(symbols, value)
			continue
		case "--max-context-bytes":
			if parsed, err := strconv.Atoi(value); err == nil && parsed >= 0 {
				budget, budgetGiven = parsed, true
				continue
			}
		case "--format":
			format = value
		}
		rest = append(rest, arg, value)
	}
	if len(symbols) < 2 {
		return run(ctx, opts, args)
	}
	if budgetGiven {
		if budget > 0 && budget < len(symbols) {
			return fmt.Errorf("%s --max-context-bytes %d cannot allocate one byte to each of %d names", command, budget, len(symbols))
		}
	}
	var outcome error
	outcomeCode := 0
	for position, symbol := range symbols {
		perSymbol := append([]string{"--symbol", symbol}, rest...)
		if budgetGiven {
			perSymbol = append(perSymbol, "--max-context-bytes", strconv.Itoa(defNameBudget(budget, len(symbols))))
		}
		var answer bytes.Buffer
		answerOpts := opts
		answerOpts.Stdout = &answer
		err := run(ctx, answerOpts, perSymbol)
		if code := ExitCode(err); err != nil && code != ExitNoMatch && code != ExitAmbiguous {
			return fmt.Errorf("%s --symbol %s: %w", command, termsafe.Line(symbol), err)
		} else if err != nil && (outcome == nil || (code == ExitNoMatch && outcomeCode != ExitNoMatch)) {
			// The first miss, else the first ambiguous name, as def reports.
			outcome, outcomeCode = err, code
		}
		if format != "json" {
			var header bytes.Buffer
			if position > 0 {
				header.WriteByte('\n')
			}
			fmt.Fprintf(&header, "== %s ==\n", termsafe.Line(symbol))
			if _, err := opts.Stdout.Write(header.Bytes()); err != nil {
				return err
			}
		}
		if _, err := opts.Stdout.Write(answer.Bytes()); err != nil {
			return err
		}
	}
	return outcome
}
