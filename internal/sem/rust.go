package sem

import "strings"

type rustImportBinding struct {
	Local  string
	Module string
}

func importedRustNames(content string) map[string][]string {
	imports := map[string][]string{}
	add := func(local, module string) {
		local = strings.TrimSpace(local)
		module = strings.TrimSpace(module)
		if local == "" || module == "" || local == "_" || local == "*" {
			return
		}
		imports[local] = append(imports[local], module)
	}

	stripped := stripCodeLiteralsAndComments(content)
	var stmt strings.Builder
	collecting := false
	for _, line := range strings.Split(stripped, "\n") {
		trimmed := strings.TrimSpace(line)
		if !collecting && !strings.HasPrefix(trimmed, "use ") && !strings.HasPrefix(trimmed, "pub use ") && !strings.HasPrefix(trimmed, "pub(crate) use ") && !strings.HasPrefix(trimmed, "pub(super) use ") && !strings.HasPrefix(trimmed, "pub(self) use ") {
			continue
		}
		if stmt.Len() > 0 {
			stmt.WriteByte(' ')
		}
		stmt.WriteString(trimmed)
		collecting = true
		if !strings.Contains(trimmed, ";") {
			continue
		}
		text := stmt.String()
		stmt.Reset()
		collecting = false
		if idx := strings.Index(text, ";"); idx >= 0 {
			text = text[:idx]
		}
		expr := strings.TrimSpace(text)
		if strings.HasPrefix(expr, "pub(crate) use ") {
			expr = strings.TrimSpace(strings.TrimPrefix(expr, "pub(crate) use "))
		} else if strings.HasPrefix(expr, "pub(super) use ") {
			expr = strings.TrimSpace(strings.TrimPrefix(expr, "pub(super) use "))
		} else if strings.HasPrefix(expr, "pub(self) use ") {
			expr = strings.TrimSpace(strings.TrimPrefix(expr, "pub(self) use "))
		} else if strings.HasPrefix(expr, "pub use ") {
			expr = strings.TrimSpace(strings.TrimPrefix(expr, "pub use "))
		} else if strings.HasPrefix(expr, "use ") {
			expr = strings.TrimSpace(strings.TrimPrefix(expr, "use "))
		}
		for _, binding := range rustUseImportBindings(expr) {
			add(binding.Local, binding.Module)
		}
	}
	for name, modules := range imports {
		imports[name] = uniqueStrings(modules)
	}
	return imports
}

func rustUseImportBindings(expr string) []rustImportBinding {
	expr = strings.TrimSpace(expr)
	if expr == "" || strings.Contains(expr, "*") {
		return nil
	}
	if open := rustTopLevelByte(expr, '{'); open >= 0 {
		close := matchDelimiter([]byte(expr), open)
		if close < 0 {
			return nil
		}
		prefix := strings.TrimSuffix(strings.TrimSpace(expr[:open]), "::")
		var out []rustImportBinding
		for _, item := range splitTopLevelCommas(expr[open+1 : close]) {
			item = strings.TrimSpace(item)
			if item == "" {
				continue
			}
			out = append(out, rustUseImportBindings(rustJoinModule(prefix, item))...)
		}
		return out
	}
	local, module := rustUseTerminalBinding(expr)
	if local == "" || module == "" {
		return nil
	}
	return []rustImportBinding{{Local: local, Module: module}}
}

func rustUseTerminalBinding(expr string) (local, module string) {
	expr = strings.TrimSpace(expr)
	if expr == "" {
		return "", ""
	}
	alias := ""
	if idx := strings.LastIndex(expr, " as "); idx >= 0 {
		alias = strings.TrimSpace(expr[idx+4:])
		expr = strings.TrimSpace(expr[:idx])
	}
	expr = strings.Trim(expr, ": ")
	if expr == "" {
		return "", ""
	}
	parts := strings.Split(expr, "::")
	if len(parts) > 0 && parts[len(parts)-1] == "self" {
		parts = parts[:len(parts)-1]
		expr = strings.Join(parts, "::")
	}
	if expr == "" {
		return alias, expr
	}
	if alias != "" {
		return alias, expr
	}
	parts = strings.Split(expr, "::")
	return parts[len(parts)-1], expr
}

func rustTopLevelByte(s string, want byte) int {
	depth := 0
	for i := 0; i < len(s); i++ {
		switch s[i] {
		case '{':
			if want == '{' && depth == 0 {
				return i
			}
			depth++
		case '}':
			if depth > 0 {
				depth--
			}
		}
	}
	return -1
}
