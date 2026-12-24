package groundtruth

import (
	"path"
	"slices"
	"strings"
)

// CallShape is one call form with the call edges that must and must not
// exist for it. Every shape has a decoy: a definition with the same name as
// the real target that nothing imports, so a by-name guess resolves to it.
type CallShape struct {
	Name     string
	Language Language
	// Files maps repository paths to source.
	Files map[string]string
	// Must lists every CALLS edge the engine must report from the shape's
	// callers; any other CALLS edge from them is wrong. MustNot names the
	// decoy edges a by-name guess would add, so the decoys are known to be
	// parsed. Endpoints are Symbol(file, qualifiedName).
	Must, MustNot []Edge
}

// Differences scores the engine's CALLS edges for the shape. Every edge from
// a caller the shape scores must be in Must: an edge to a decoy, or to any
// other same-named definition in the repository, is reported as forbidden.
func (s CallShape) Differences(calls []Edge) []string {
	callers := map[string]bool{}
	for _, e := range append(slices.Clone(s.Must), s.MustNot...) {
		callers[e.From] = true
	}
	got := map[Edge]bool{}
	var out []string
	for _, e := range calls {
		if !callers[e.From] || got[e] {
			continue
		}
		got[e] = true
		if !slices.Contains(s.Must, e) {
			out = append(out, "forbidden call "+e.String())
		}
	}
	for _, e := range s.Must {
		if !got[e] {
			out = append(out, "missing call "+e.String())
		}
	}
	slices.Sort(out)
	return out
}

// ID names the shape in recorded gaps.
func (s CallShape) ID() string { return "calls/" + strings.ToLower(string(s.Language)) + "/" + s.Name }

type shapeFile struct{ name, source string }

type shapeEdge struct{ from, to string }

// shape builds a CallShape whose files live under shapes/<lang>/<name>/ and
// whose edge endpoints are written "file#qualified" relative to that root.
func shape(lang Language, name string, files []shapeFile, must, mustNot []shapeEdge) CallShape {
	root := path.Join("shapes", strings.ToLower(string(lang)), name)
	s := CallShape{Name: name, Language: lang, Files: map[string]string{}}
	for _, f := range files {
		s.Files[path.Join(root, f.name)] = f.source
	}
	qualify := func(edges []shapeEdge) []Edge {
		out := make([]Edge, 0, len(edges))
		for _, e := range edges {
			out = append(out, Edge{From: path.Join(root, e.from), To: path.Join(root, e.to)})
		}
		return out
	}
	s.Must, s.MustNot = qualify(must), qualify(mustNot)
	return s
}

// CallShapes returns the fixed list of call shapes, in a fixed order.
func CallShapes() []CallShape {
	const (
		tsTarget = "export function run(): number {\n  return 1;\n}\n"
		tsDecoy  = "export function run(): number {\n  return 2;\n}\n"
		pyTarget = "def run():\n    return 1\n"
		pyDecoy  = "def run():\n    return 2\n"
		tsClassA = "export class A {\n  helper(): number {\n    return 1;\n  }\n\n  go(): number {\n    return this.helper();\n  }\n}\n"
		tsClassB = "export class B {\n  helper(): number {\n    return 2;\n  }\n}\n"
		pyClassA = "class A:\n    def helper(self):\n        return 1\n\n    def go(self):\n        return self.helper()\n"
		pyClassB = "class B:\n    def helper(self):\n        return 2\n"
	)
	ts, py := TypeScript, Python
	return []CallShape{
		shape(ts, "named-import", []shapeFile{
			{"target.ts", tsTarget}, {"decoy.ts", tsDecoy},
			{"caller.ts", "import { run } from \"./target\";\n\nexport function caller(): number {\n  return run();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "target.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "aliased-import", []shapeFile{
			{"target.ts", tsTarget}, {"decoy.ts", tsDecoy},
			{"caller.ts", "import { run as go } from \"./target\";\n\nexport function caller(): number {\n  return go();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "target.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "namespace-import", []shapeFile{
			{"target.ts", tsTarget}, {"decoy.ts", tsDecoy},
			{"caller.ts", "import * as target from \"./target\";\n\nexport function caller(): number {\n  return target.run();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "target.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "default-import", []shapeFile{
			{"target.ts", "export default function run(): number {\n  return 1;\n}\n"}, {"decoy.ts", tsDecoy},
			{"caller.ts", "import go from \"./target\";\n\nexport function caller(): number {\n  return go();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "target.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "barrel-reexport", []shapeFile{
			{"target.ts", tsTarget}, {"decoy.ts", tsDecoy},
			{"barrel.ts", "export { run } from \"./target\";\n"},
			{"caller.ts", "import { run } from \"./barrel\";\n\nexport function caller(): number {\n  return run();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "target.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "star-reexport", []shapeFile{
			{"target.ts", tsTarget}, {"decoy.ts", tsDecoy},
			{"barrel.ts", "export * from \"./target\";\n"},
			{"caller.ts", "import { run } from \"./barrel\";\n\nexport function caller(): number {\n  return run();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "target.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "local-definition", []shapeFile{
			{"decoy.ts", tsDecoy},
			{"caller.ts", "function run(): number {\n  return 1;\n}\n\nexport function caller(): number {\n  return run();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "caller.ts#run"}}, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "this-method", []shapeFile{
			{"a.ts", tsClassA}, {"b.ts", tsClassB},
		}, []shapeEdge{{"a.ts#A.go", "a.ts#A.helper"}}, []shapeEdge{{"a.ts#A.go", "b.ts#B.helper"}}),
		shape(ts, "inherited-method", []shapeFile{
			{"a.ts", tsClassA}, {"b.ts", tsClassB},
			{"c.ts", "import { A } from \"./a\";\n\nexport class C extends A {\n  again(): number {\n    return this.helper();\n  }\n}\n"},
		}, []shapeEdge{{"c.ts#C.again", "a.ts#A.helper"}}, []shapeEdge{{"c.ts#C.again", "b.ts#B.helper"}}),
		shape(ts, "constructed-receiver", []shapeFile{
			{"a.ts", tsClassA}, {"b.ts", tsClassB},
			{"caller.ts", "import { A } from \"./a\";\n\nexport function caller(): number {\n  const value = new A();\n  return value.helper();\n}\n"},
		}, []shapeEdge{{"caller.ts#caller", "a.ts#A.helper"}}, []shapeEdge{{"caller.ts#caller", "b.ts#B.helper"}}),
		shape(ts, "parameter-shadow", []shapeFile{
			{"decoy.ts", tsDecoy},
			{"caller.ts", "export function caller(run: () => number): number {\n  return run();\n}\n"},
		}, nil, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),
		shape(ts, "unresolved-bare", []shapeFile{
			{"decoy.ts", tsDecoy},
			// run is an ambient global here; the decoy is a module, so its
			// run is not in global scope.
			{"caller.ts", "export function caller(): number {\n  return run();\n}\n"},
		}, nil, []shapeEdge{{"caller.ts#caller", "decoy.ts#run"}}),

		shape(py, "from-import", []shapeFile{
			{"target.py", pyTarget}, {"decoy.py", pyDecoy},
			{"caller.py", "from target import run\n\n\ndef caller():\n    return run()\n"},
		}, []shapeEdge{{"caller.py#caller", "target.py#run"}}, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
		shape(py, "aliased-import", []shapeFile{
			{"target.py", pyTarget}, {"decoy.py", pyDecoy},
			{"caller.py", "from target import run as go\n\n\ndef caller():\n    return go()\n"},
		}, []shapeEdge{{"caller.py#caller", "target.py#run"}}, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
		shape(py, "module-import", []shapeFile{
			{"target.py", pyTarget}, {"decoy.py", pyDecoy},
			{"caller.py", "import target\n\n\ndef caller():\n    return target.run()\n"},
		}, []shapeEdge{{"caller.py#caller", "target.py#run"}}, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
		shape(py, "star-import", []shapeFile{
			{"target.py", pyTarget}, {"decoy.py", pyDecoy},
			{"caller.py", "from target import *\n\n\ndef caller():\n    return run()\n"},
		}, []shapeEdge{{"caller.py#caller", "target.py#run"}}, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
		shape(py, "package-relative-import", []shapeFile{
			{"pkg/__init__.py", ""}, {"pkg/target.py", pyTarget}, {"pkg/decoy.py", pyDecoy},
			{"pkg/caller.py", "from .target import run\n\n\ndef caller():\n    return run()\n"},
		}, []shapeEdge{{"pkg/caller.py#caller", "pkg/target.py#run"}}, []shapeEdge{{"pkg/caller.py#caller", "pkg/decoy.py#run"}}),
		shape(py, "local-definition", []shapeFile{
			{"decoy.py", pyDecoy},
			{"caller.py", "def run():\n    return 1\n\n\ndef caller():\n    return run()\n"},
		}, []shapeEdge{{"caller.py#caller", "caller.py#run"}}, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
		shape(py, "self-method", []shapeFile{
			{"a.py", pyClassA}, {"b.py", pyClassB},
		}, []shapeEdge{{"a.py#A.go", "a.py#A.helper"}}, []shapeEdge{{"a.py#A.go", "b.py#B.helper"}}),
		shape(py, "inherited-method", []shapeFile{
			{"a.py", pyClassA}, {"b.py", pyClassB},
			{"c.py", "from a import A\n\n\nclass C(A):\n    def again(self):\n        return self.helper()\n"},
		}, []shapeEdge{{"c.py#C.again", "a.py#A.helper"}}, []shapeEdge{{"c.py#C.again", "b.py#B.helper"}}),
		shape(py, "constructed-receiver", []shapeFile{
			{"a.py", pyClassA}, {"b.py", pyClassB},
			{"caller.py", "from a import A\n\n\ndef caller():\n    value = A()\n    return value.helper()\n"},
		}, []shapeEdge{{"caller.py#caller", "a.py#A.helper"}}, []shapeEdge{{"caller.py#caller", "b.py#B.helper"}}),
		shape(py, "parameter-shadow", []shapeFile{
			{"decoy.py", pyDecoy},
			{"caller.py", "def caller(run):\n    return run()\n"},
		}, nil, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
		shape(py, "unresolved-bare", []shapeFile{
			{"decoy.py", pyDecoy},
			{"caller.py", "def caller():\n    return run()\n"},
		}, nil, []shapeEdge{{"caller.py#caller", "decoy.py#run"}}),
	}
}
