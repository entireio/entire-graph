package cli

import (
	"fmt"
	"strconv"
	"strings"
)

// riskGate is the verdict of --fail-on and --max-dependents. It judges only
// what the report measured: an overall level of not_assessed never meets
// --fail-on, and an entity whose callers the graph did not resolve has no
// dependent count to compare. Both cases are named in Notes instead, so a
// pass is never mistaken for "checked and safe".
type riskGate struct {
	FailOn riskLevel `json:"fail_on,omitempty"`
	// MaxDependents is omitted when --max-dependents was not given.
	MaxDependents *int     `json:"max_dependents,omitempty"`
	Failed        bool     `json:"failed"`
	Reasons       []string `json:"reasons"`
	Notes         []string `json:"notes,omitempty"`
}

// riskLevelRank orders the assessed levels; not_assessed ranks below all of
// them so that it never meets a threshold.
func riskLevelRank(level riskLevel) int {
	switch level {
	case riskHigh:
		return 3
	case riskMedium:
		return 2
	case riskLow:
		return 1
	default:
		return 0
	}
}

// riskGraphDependents is the gate's dependent count for one entity: the
// production callers and the symbols that use it as a type, as the graph
// resolved them. Types the entity itself uses are not dependents. It is not
// the diff's short-name dependents_count, which collides on common names.
func riskGraphDependents(entry riskEntry) int {
	return entry.Evidence.DirectCallers + entry.Evidence.IncomingTypeConsumers
}

// applyRiskGate records the gate on report and returns the ResultError that
// carries ExitThreshold when a threshold is exceeded. With neither flag set
// it leaves the report untouched and returns nil.
func applyRiskGate(report *riskReport, flags riskFlags) error {
	if flags.FailOn == "" && flags.MaxDependents < 0 {
		return nil
	}
	gate := &riskGate{FailOn: flags.FailOn, Reasons: []string{}}
	if flags.FailOn != "" {
		if report.OverallRisk == riskNotAssessed {
			gate.Notes = append(gate.Notes, "the change was not assessed, so --fail-on was not applied")
		} else if riskLevelRank(report.OverallRisk) >= riskLevelRank(flags.FailOn) {
			gate.Reasons = append(gate.Reasons, fmt.Sprintf("overall risk %s is at or above --fail-on %s", riskLabel(report.OverallRisk), flags.FailOn))
		}
	}
	if flags.MaxDependents >= 0 {
		limit := flags.MaxDependents
		gate.MaxDependents = &limit
		unmeasured := 0
		for _, entry := range report.Entries {
			if entry.Level == riskNotAssessed {
				continue
			}
			if !entry.GraphResolved {
				unmeasured++
				continue
			}
			if count := riskGraphDependents(entry); count > limit {
				gate.Reasons = append(gate.Reasons, fmt.Sprintf("%s (%s) has %d graph dependent%s (%d direct caller%s, used as a type by %d symbol%s), above --max-dependents %d",
					entry.Name, riskEntryLocation(entry), count, plural(count), entry.Evidence.DirectCallers, plural(entry.Evidence.DirectCallers), entry.Evidence.IncomingTypeConsumers, plural(entry.Evidence.IncomingTypeConsumers), limit))
			}
		}
		if unmeasured > 0 {
			gate.Notes = append(gate.Notes, fmt.Sprintf("%d assessed entit%s had no graph evidence (see its limitations), so --max-dependents could not count %s dependents", unmeasured, pluralY(unmeasured), itsTheir(unmeasured)))
		}
	}
	if report.EntitiesSkipped > 0 {
		gate.Notes = append(gate.Notes, fmt.Sprintf("the gate judged %d of %d changed entities; raise --max-entities to judge the rest", len(report.Entries), report.EntitiesChanged))
	}
	gate.Failed = len(gate.Reasons) > 0
	report.Gate = gate
	if !gate.Failed {
		return nil
	}
	reason := "risk: gate failed: " + gate.Reasons[0]
	if more := len(gate.Reasons) - 1; more > 0 {
		reason += fmt.Sprintf(" (and %d more)", more)
	}
	return &ResultError{Code: ExitThreshold, Reason: reason}
}

func riskEntryLocation(entry riskEntry) string {
	if entry.FilePath == "" {
		return entry.Kind
	}
	if entry.StartLine > 0 {
		return entry.FilePath + ":" + strconv.Itoa(entry.StartLine)
	}
	return entry.FilePath
}

func (gate *riskGate) verdict() string {
	if gate.Failed {
		return "FAILED"
	}
	return "PASSED"
}

func (gate *riskGate) thresholdList() []string {
	var parts []string
	if gate.FailOn != "" {
		parts = append(parts, "--fail-on "+string(gate.FailOn))
	}
	if gate.MaxDependents != nil {
		parts = append(parts, "--max-dependents "+strconv.Itoa(*gate.MaxDependents))
	}
	return parts
}

func (gate *riskGate) thresholds() string {
	return strings.Join(gate.thresholdList(), ", ")
}

func itsTheir(count int) string {
	if count == 1 {
		return "its"
	}
	return "their"
}
