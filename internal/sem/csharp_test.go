package sem

import (
	"strings"
	"testing"
)

// C# call idioms the generic scanners miss (evidence: on dotnet/efcore the
// focus method HistoryRepository.GetCreateCommands kept 1 of 4 outbound
// edges): one-hop typed-property chains (`Dependencies.ModelDiffer.
// GetDifferences(...)` where `Dependencies` is a class-level typed property
// and `ModelDiffer` an interface-typed property on its — record — type),
// single-hop typed-member receivers, and extension-method calls
// (`model.GetRelationalModel()` targeting a static method with a `this`
// first parameter on an unrelated static class).
func TestCSharpReceiverCallIdioms(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/Migrations/HistoryRepository.cs", `// Licensed to the .NET Foundation under one or more agreements.

namespace Microsoft.EntityFrameworkCore.Migrations;

public abstract class HistoryRepository : IHistoryRepository
{
    private IModel? _model;

    protected HistoryRepository(HistoryRepositoryDependencies dependencies)
    {
        Dependencies = dependencies;
    }

    protected virtual HistoryRepositoryDependencies Dependencies { get; }

    protected virtual IReadOnlyList<MigrationCommand> GetCreateCommands()
    {
        var model = EnsureModel();

        var operations = Dependencies.ModelDiffer.GetDifferences(null, model.GetRelationalModel());
        var commandList = Dependencies.MigrationsSqlGenerator.Generate(operations, model);
        return commandList;
    }

    private IModel EnsureModel()
    {
        Dependencies.Validate();
        return _model;
    }
}
`)
	writeFile(t, repo, "src/Migrations/HistoryRepositoryDependencies.cs", `namespace Microsoft.EntityFrameworkCore.Migrations;

public sealed record HistoryRepositoryDependencies
{
    public HistoryRepositoryDependencies(
        IMigrationsModelDiffer modelDiffer,
        IMigrationsSqlGenerator migrationsSqlGenerator)
    {
        ModelDiffer = modelDiffer;
        MigrationsSqlGenerator = migrationsSqlGenerator;
    }

    public IMigrationsModelDiffer ModelDiffer { get; init; }

    public IMigrationsSqlGenerator MigrationsSqlGenerator { get; init; }

    public void Validate()
    {
    }
}
`)
	writeFile(t, repo, "src/Migrations/IMigrationsModelDiffer.cs", `namespace Microsoft.EntityFrameworkCore.Migrations;

public interface IMigrationsModelDiffer
{
    bool HasDifferences(IRelationalModel? source, IRelationalModel? target);

    IReadOnlyList<MigrationOperation> GetDifferences(IRelationalModel? source, IRelationalModel? target);
}
`)
	writeFile(t, repo, "src/Migrations/IMigrationsSqlGenerator.cs", `namespace Microsoft.EntityFrameworkCore.Migrations;

public interface IMigrationsSqlGenerator
{
    IReadOnlyList<MigrationCommand> Generate(
        IReadOnlyList<MigrationOperation> operations,
        IModel? model = null);
}
`)
	writeFile(t, repo, "src/Migrations/MigrationsSqlGenerator.cs", `namespace Microsoft.EntityFrameworkCore.Migrations;

public class MigrationsSqlGenerator : IMigrationsSqlGenerator
{
    public virtual IReadOnlyList<MigrationCommand> Generate(
        IReadOnlyList<MigrationOperation> operations,
        IModel? model = null)
        => new List<MigrationCommand>();
}
`)
	writeFile(t, repo, "src/Metadata/IModel.cs", `namespace Microsoft.EntityFrameworkCore.Metadata;

public interface IModel
{
    object? FindRuntimeAnnotationValue(string name);
}
`)
	writeFile(t, repo, "src/Extensions/RelationalModelExtensions.cs", `namespace Microsoft.EntityFrameworkCore;

public static class RelationalModelExtensions
{
    public static IRelationalModel GetRelationalModel(this IModel model)
        => (IRelationalModel)model.FindRuntimeAnnotationValue(RelationalAnnotationNames.RelationalModel);
}
`)
	writeFile(t, repo, "src/SqlServer/SqlServerHistoryRepository.cs", `namespace Microsoft.EntityFrameworkCore.SqlServer.Migrations.Internal;

public class SqlServerHistoryRepository : HistoryRepository
{
    protected virtual bool HasPendingChanges()
        => Dependencies.ModelDiffer.HasDifferences(null, null);
}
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

	// Typed property chain through a record declared in another file, landing
	// on the interface's method symbol (how the call is dispatched in C#).
	if r, ok := calls["HistoryRepository.GetCreateCommands->IMigrationsModelDiffer.GetDifferences"]; !ok || r.Reason != "method call resolved via typed property chain receiver" {
		t.Fatalf("typed property chain call (GetDifferences) not resolved: %#v", calls)
	}
	if _, ok := calls["HistoryRepository.GetCreateCommands->IMigrationsSqlGenerator.Generate"]; !ok {
		t.Fatalf("typed property chain call (Generate) not resolved: %#v", calls)
	}
	// The chain tail `MigrationsSqlGenerator.Generate(` must not be misread as
	// a static call on the concrete class of the same name (EF Core names
	// properties after their concrete type): the property is interface-typed.
	if _, ok := calls["HistoryRepository.GetCreateCommands->MigrationsSqlGenerator.Generate"]; ok {
		t.Fatalf("chain tail misresolved as static call on the concrete class: %#v", calls)
	}
	// Extension method: receiver typed IModel by the factory return, target is
	// the unique static method with a `this` first parameter.
	if r, ok := calls["HistoryRepository.GetCreateCommands->RelationalModelExtensions.GetRelationalModel"]; !ok || r.Reason != "method call resolved to the unique C# extension method" {
		t.Fatalf("extension method call not resolved: %#v", calls)
	}
	// Same-class bare call still resolves (regression guard for the eval's
	// fourth edge).
	if _, ok := calls["HistoryRepository.GetCreateCommands->HistoryRepository.EnsureModel"]; !ok {
		t.Fatalf("same-class call not resolved: %#v", calls)
	}
	// Single-hop member receiver: property typed by a record with the method
	// declared directly on it.
	if r, ok := calls["HistoryRepository.EnsureModel->HistoryRepositoryDependencies.Validate"]; !ok || r.Reason != "method call resolved via typed property receiver" {
		t.Fatalf("typed member receiver call not resolved: %#v", calls)
	}
	// A subclass inherits the base class's typed property: the chain types
	// `Dependencies` by walking up the inheritance chain.
	if _, ok := calls["SqlServerHistoryRepository.HasPendingChanges->IMigrationsModelDiffer.HasDifferences"]; !ok {
		t.Fatalf("inherited typed property chain call not resolved: %#v", calls)
	}
	// The chain hops must not surface the intermediate property names as call
	// targets (the eval forbids Dependencies/ModelDiffer/... as outbound).
	for key := range calls {
		if strings.HasPrefix(key, "HistoryRepository.GetCreateCommands->") {
			for _, forbidden := range []string{"Dependencies", "ModelDiffer", "MigrationsSqlGenerator", "model", "operations", "commandList"} {
				if strings.HasSuffix(key, "."+forbidden) || strings.HasSuffix(key, ">"+forbidden) {
					t.Fatalf("forbidden outbound target %s: %#v", key, calls)
				}
			}
		}
	}
}

// C# record declarations are real types: the record surfaces as a class-kind
// symbol and its properties/methods are qualified members under it. Without
// this every `*Dependencies` parameter object is invisible.
func TestCSharpRecordSymbols(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "src/Deps.cs", `namespace Example;

public sealed record ServiceDependencies
{
    public IServiceHelper Helper { get; init; }

    public void Validate()
    {
    }
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	kinds := map[string]string{}
	for _, s := range snapshot.Symbols {
		kinds[s.Name+"|"+s.Kind] = s.ContainerID
	}
	if _, ok := kinds["ServiceDependencies|class"]; !ok {
		t.Fatalf("record not extracted as class symbol: %#v", kinds)
	}
	if container := kinds["Helper|field"]; !strings.HasSuffix(container, "ServiceDependencies") {
		t.Fatalf("record property not contained by the record: %#v", kinds)
	}
	if container := kinds["Validate|method"]; !strings.HasSuffix(container, "ServiceDependencies") {
		t.Fatalf("record method not contained by the record: %#v", kinds)
	}
}
