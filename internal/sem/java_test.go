package sem

import (
	"strings"
	"testing"
)

// Java call idioms the generic scanners miss (evidence: on square/retrofit the
// focus method Retrofit.Builder.build resolved 0/5 inbound and 1/3 outbound
// CALLS edges): nested-type fluent constructor chains
// (`new Retrofit.Builder().baseUrl(...).build()`) and declared-type locals
// (`BuiltInFactories b = Platform.builtInFactories;`).
func TestJavaBuilderChainAndTypedLocalCalls(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "retrofit/Retrofit.java", `package retrofit2;

public final class Retrofit {
  public static final class Builder {
    public Builder baseUrl(String baseUrl) {
      return this;
    }

    public Builder addConverterFactory(Factory factory) {
      return this;
    }

    public Retrofit build() {
      Executor callbackExecutor = this.callbackExecutor;
      BuiltInFactories builtInFactories = Platform.builtInFactories;
      List<Factory> defaultCallAdapterFactories =
          builtInFactories.createDefaultCallAdapterFactories(callbackExecutor);
      List<Factory> defaultConverterFactories =
          builtInFactories.createDefaultConverterFactories();
      return new Retrofit();
    }
  }
}
`)
	writeFile(t, repo, "retrofit/BuiltInFactories.java", `package retrofit2;

class BuiltInFactories {
  List<Factory> createDefaultCallAdapterFactories(Executor callbackExecutor) {
    return null;
  }

  List<Factory> createDefaultConverterFactories() {
    return null;
  }
}
`)
	writeFile(t, repo, "retrofit/Platform.java", `package retrofit2;

final class Platform {
  static final BuiltInFactories builtInFactories = new BuiltInFactories();
}
`)
	// A same-named nested Builder in another outer class: the spelled
	// `new Retrofit.Builder()` qualifier must pick the right one.
	writeFile(t, repo, "samples/AnnotatedConverterFactory.java", `package samples;

public class AnnotatedConverterFactory {
  public static final class Builder {
    public Builder add(Class<?> cls) {
      return this;
    }

    public AnnotatedConverterFactory create() {
      return new AnnotatedConverterFactory();
    }
  }
}
`)
	writeFile(t, repo, "samples/SimpleService.java", `package samples;

public final class SimpleService {
  public static void main(String... args) {
	new ForeignBuilder().run();
    Retrofit retrofit =
        new Retrofit.Builder()
            .baseUrl(API_URL)
            .addConverterFactory(GsonConverterFactory.create())
            .build();
  }
}
`)
	// This Go declaration shares the Java spelling, but Java cannot construct it.
	// The fluent-constructor resolver must not turn the name match into a CALLS
	// edge merely because the workspace has no Java ForeignBuilder.
	writeFile(t, repo, "foreign/builder.go", `package foreign

type ForeignBuilder struct{}

func (ForeignBuilder) run() {}
`)

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	calls := map[string]RelationRecord{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" {
			calls[lastSegment(r.FromID)+"->"+lastSegment(r.ToID)] = r
		}
	}
	// Fluent chain: every chained method resolves against the constructed
	// nested type, including the terminal build() past nested call arguments.
	builder := "Retrofit.Builder"

	for _, method := range []string{"baseUrl", "addConverterFactory", "build"} {
		target := builder + "." + method
		r, ok := calls["SimpleService.main->"+target]
		if !ok {
			t.Fatalf("fluent constructor chain call to %s not resolved: %#v", target, calls)
		}
		if r.Reason != "method call resolved via fluent constructor chain type" {
			t.Fatalf("chain call to %s resolved through %q", target, r.Reason)
		}
		if to := findSymbolByID(snapshot.Symbols, r.ToID); to.FilePath != "retrofit/Retrofit.java" {
			t.Fatalf("chain call to %s resolved into %s, want retrofit/Retrofit.java", target, to.FilePath)
		}
	}
	// Declared-type local receiver.
	for _, target := range []string{"BuiltInFactories.createDefaultCallAdapterFactories", "BuiltInFactories.createDefaultConverterFactories"} {
		if _, ok := calls[builder+".build->"+target]; !ok {
			t.Fatalf("typed-local receiver call to %s not resolved: %#v", target, calls)
		}
	}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" && lastSegment(r.FromID) == "SimpleService.main" && strings.Contains(r.ToID, "foreign/builder.go") {
			t.Fatalf("Java constructor chain resolved to a foreign Go type: %#v", r)
		}
	}
}

func findSymbolByID(symbols []SymbolRecord, id string) SymbolRecord {
	for _, s := range symbols {
		if s.ID == id {
			return s
		}
	}
	return SymbolRecord{}
}

// Worker count must preserve scoped receivers, selected overloads,
// confidence and call-site evidence in the complete stream.
func TestJavaReceiverWorkerOrder(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/java-receivers", repo)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
		})
	}
}
