package sem

// GeneratedFileCode labels a changed file that carries a generated-code
// marker. It is information, not a coverage gap: the file was analyzed in
// full. The label travels as a warning so the frozen diff payload keeps its
// shape (ADR 0001).
const GeneratedFileCode = "W_GENERATED_FILE"

func generatedFileWarning(path string) ProviderWarning {
	return ProviderWarning{
		Code:                 GeneratedFileCode,
		Severity:             "info",
		FilePath:             path,
		EffectOnCompleteness: "none; the file carries a generated-code marker, so its changes are likely tool output",
		EffectScope:          DiagnosticEffectScope(GeneratedFileCode, path),
	}
}

// GeneratedFiles returns the paths a diff labelled as generated.
func GeneratedFiles(warnings []ProviderWarning) map[string]bool {
	paths := map[string]bool{}
	for _, warning := range warnings {
		if warning.Code == GeneratedFileCode && warning.FilePath != "" {
			paths[warning.FilePath] = true
		}
	}
	return paths
}
