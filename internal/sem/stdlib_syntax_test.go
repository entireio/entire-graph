package sem

import (
	"strings"
	"testing"
)

func TestLibcxxHeadersPreserveDeclarations(t *testing.T) {
	t.Parallel()
	const source = `#ifndef _LIBCPP_EXAMPLE
#define _LIBCPP_EXAMPLE
_LIBCPP_PUSH_MACROS
_LIBCPP_BEGIN_NAMESPACE_STD
template <class T>
[[__nodiscard__]] inline _LIBCPP_HIDE_FROM_ABI _LIBCPP_CONSTEXPR_SINCE_CXX20 T
pick(T value) _NOEXCEPT {
  _LIBCPP_REQUIRE_CPP17_OUTPUT_ITERATOR(
      T, decltype(*value), "requires an OutputIterator →");
  return choose(value, typename iterator_traits<T>::iterator_category());
}
template <typename T>
_LIBCPP_EXPORTED_FROM_ABI _LIBCPP_DEPRECATED_IN_CXX14 void
exchange(T a, T b) _NOEXCEPT_(_NOEXCEPT_(swap(a, b))) {
  swap(a, b);
}
_LIBCPP_END_NAMESPACE_STD
_LIBCPP_POP_MACROS
#endif
`
	for _, sep := range []string{"\n", "\r\n"} {
		src := strings.ReplaceAll(source, "\n", sep)
		masked := maskCPlusPlusUnsupportedSyntax(src)
		if len(src) != len(masked) || strings.Count(masked, sep) != strings.Count(src, sep) {
			t.Fatalf("offsets changed for %q: %q", sep, masked)
		}
		entities, _, status := TreeSitterParser{}.ParseWithStatus("algorithm.hpp", src)
		if status.ParseError {
			t.Fatal(status.Detail)
		}
		want := map[string]int{"pick": 5, "exchange": 12}
		for _, e := range entities {
			if e.Kind == "class" || (e.Kind == "function" && strings.HasPrefix(e.Name, "_LIBCPP_")) {
				t.Errorf("misread a template parameter or namespace macro as %s %q", e.Kind, e.Name)
			}
			if line, ok := want[e.Name]; ok {
				if e.Kind != "function" || e.StartLine != line || !strings.Contains(e.Signature, "_NOEXCEPT") {
					t.Errorf("unexpected declaration: %+v", e)
				}
				delete(want, e.Name)
			}
		}
		if len(want) > 0 {
			t.Fatalf("missing functions %v", want)
		}
	}
}

func TestLibcxxFieldNamesSurviveAttributes(t *testing.T) {
	t.Parallel()
	const source = "_LIBCPP_BEGIN_NAMESPACE_STD\ntemplate<class Iter>\nstruct Result {\n  _LIBCPP_NO_UNIQUE_ADDRESS Iter in;\n};\n_LIBCPP_END_NAMESPACE_STD\n"
	entities, _, status := TreeSitterParser{}.ParseWithStatus("result.hpp", source)
	if status.ParseError {
		t.Fatal(status.Detail)
	}
	for _, e := range entities {
		if e.Kind == "field" && e.Name == "Result.in" && e.StartLine == 4 {
			return
		}
	}
	t.Fatalf("missing Result.in: %+v", entities)
}

func TestLibcxxTemplateAndLambdaSyntax(t *testing.T) {
	t.Parallel()
	for _, body := range []string{
		"template<class T, enable_if_t<sizeof(T) == 4 && _LIBCPP_ALIGNOF(T) >= _LIBCPP_ALIGNOF(int), int> = 0>\nvoid check(T x) {}",
		"template<class T> void check(T x) {\n  auto impl = [&]<class U>(U v) _LIBCPP_NO_SANITIZE(\"memory\") noexcept { return v; };\n}",
		"template<class T> void check(T x) {\n  use(typename std::_IterOps<T>::template __iterator_category<T>());\n}",
		"auto check() {\n  return [&](auto lhs, auto rhs) -> bool {\n    return lhs < rhs;\n  };\n}",
		"void check() {\n  if (auto code = get();\n      !valid(code)) {\n    report(code);\n  }\n}",
	} {
		src := "_LIBCPP_BEGIN_NAMESPACE_STD\n" + body + "\n_LIBCPP_END_NAMESPACE_STD\n"
		entities, _, status := TreeSitterParser{}.ParseWithStatus("test.hpp", src)
		if status.ParseError || len(entities) != 1 || entities[0].Name != "check" {
			t.Errorf("%s: %s, got %v", body, status.Detail, entities)
		}
	}
}

func TestLibcxxMalformedSourceStillFails(t *testing.T) {
	t.Parallel()
	for _, s := range []string{"void broken( {", "void bad() {\n_LIBCPP_REQUIRE_CPP17_OUTPUT_ITERATOR(T, decltype(x);\n}", "_LIBCPP_FUTURE_UNKNOWN int broken(int x) {}"} {
		if _, _, status := (TreeSitterParser{}).ParseWithStatus("test.hpp", "_LIBCPP_BEGIN_NAMESPACE_STD\n"+s+"\n_LIBCPP_END_NAMESPACE_STD\n"); !status.ParseError {
			t.Errorf("lost error in %q", s)
		}
	}
}

func TestPythonTemplateStrings(t *testing.T) {
	t.Parallel()
	for _, lit := range []string{`t""`, `T"hello {arg!s}"`, `rt"hello {arg}"`, `Tr'raw'`, `t"one" t"two"`, `t"""hi {arg}"""`} {
		src := "from lib import convert\n_Template = type(" + lit + ")\ndef render(arg):\n    return convert(" + lit + ")\n"
		entities, _, status := TreeSitterParser{}.ParseWithStatus("annotationlib.py", src)
		if status.ParseError {
			t.Errorf("%s: %s", lit, status.Detail)
			continue
		}
		symbols := entitySymbols("local/test", "annotationlib.py", "Python", entities)
		if !newPythonBareImportScopes(t.Context(), src, symbols).complete {
			t.Errorf("incomplete scopes for %s", lit)
		}
		found := false
		for _, e := range entities {
			if e.Name == "render" && e.StartLine == 3 && e.EndLine == 4 && strings.Contains(src[e.sourceStartByte:e.sourceEndByte], lit) {
				found = true
			}
		}
		if !found {
			t.Errorf("missing render with original source for %s", lit)
		}
	}
}

func TestPythonTemplateStringsKeepRealErrors(t *testing.T) {
	t.Parallel()
	for _, src := range []string{`x = t"unclosed {arg"`, `x = tt"bad"`, `x = t"one" "two"`, `x = f"one" t"two"`, `x = t "space"`, "x = t\"\"\ndef broken(\n"} {
		if _, _, status := (TreeSitterParser{}).ParseWithStatus("test.py", src); !status.ParseError {
			t.Errorf("lost error in %q", src)
		}
	}
}
