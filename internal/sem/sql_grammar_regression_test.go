package sem

import (
	"context"
	"testing"

	sqlgrammar "github.com/entireio/entire-graph/internal/sem/grammars/sql"
	sitter "github.com/smacker/go-tree-sitter"
)

// Issue #433: Prisma writes enum changes, index drops and date arithmetic with
// schema-qualified names, and the tree-sitter-sql snapshot vendored before
// v0.3.13 rejected all three, so valid migrations were E_PARSE_ERROR and
// `graph health` reported a migrations folder as unsafe. None of these
// statements reaches a mask in maskPostgresUnsupportedSyntax, so they test the
// grammar itself.
func TestSQLGrammarParsesPrismaPostgresStatements(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name   string
		source string
		want   map[string]string // entity name -> kind, each expected exactly once
	}{
		{
			name: "schema-qualified ALTER TYPE",
			source: `CREATE TYPE "public"."Status" AS ENUM ('A');
ALTER TYPE "public"."Status" ADD VALUE 'B';
ALTER TYPE public.status RENAME VALUE 'a' TO 'b';
ALTER TYPE "public"."Status" OWNER TO admin;
CREATE TABLE "public"."Order" ("id" TEXT, "status" "public"."Status");
`,
			want: map[string]string{"public.Order": "table"},
		},
		{
			name: "schema-qualified DROP INDEX",
			source: `CREATE TABLE "public"."Item" ("id" TEXT, "email" TEXT);
CREATE UNIQUE INDEX "Item_email_key" ON "public"."Item"("email");
DROP INDEX "public"."Item_email_key";
DROP INDEX IF EXISTS public.item_email_idx;
CREATE INDEX "Item_id_idx" ON "public"."Item"("id");
`,
			want: map[string]string{"public.Item": "table", "Item_email_key": "index", "Item_id_idx": "index"},
		},
		{
			name: "EXTRACT(field FROM ...)",
			source: `SELECT EXTRACT(EPOCH FROM now()) AS secs;
CREATE VIEW "public"."Ages" AS
  SELECT "id", EXTRACT(YEAR FROM age(now(), "createdAt")) AS years FROM "public"."Item";
`,
			want: map[string]string{"public.Ages": "view"},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			entities, _, status := TreeSitterParser{}.ParseWithStatus("migration.sql", tc.source)
			if status.ParseError {
				t.Fatalf("valid PostgreSQL flagged as a parse error: %s", status.Detail)
			}
			for name, kind := range tc.want {
				if n := countEntity(entities, kind, name); n != 1 {
					t.Errorf("%s %s found %d times, want 1; entities = %v", kind, name, n, entityNames(entities))
				}
			}
		})
	}
}

// New dialect-specific keywords in v0.3.13 must still work as ordinary
// PostgreSQL identifiers. In particular, a column named object_id must not
// require the argument list of SQL Server's OBJECT_ID function.
func TestSQLGrammarPreservesIdentifiers(t *testing.T) {
	t.Parallel()
	for _, query := range []string{
		"SELECT object_id FROM t",
		"SELECT ObJeCt_Id, t.object_id FROM t WHERE object_id = 1 ORDER BY object_id",
		"SELECT object_id.id FROM object_id",
		"SELECT object_id(id) FROM t",
		"SELECT OBJECT_ID(N'dbo.items', N'U')",
		"SELECT pivot.id FROM t pivot WHERE pivot.id = 1",
		"SELECT 1 FROM t unpivot",
		"SELECT 1 FROM t qualify",
		"SELECT qualify.id FROM t qualify WHERE qualify.id > 0",
		"SELECT qualify.* FROM public.t QuAliFy ORDER BY qualify.id",
		`SELECT * FROM "public"."T" /* comment */ qualify LEFT JOIN u ON qualify.id = u.id`,
		"SELECT * FROM t JOIN u qualify ON t.id = qualify.id",
		"SELECT * FROM (SELECT id FROM t) qualify",
		"SELECT qualify.id FROM t qualify WHERE qualify.id IN (SELECT qualify.id FROM u qualify)",
		"SELECT * FROM t, u qualify",
		"SELECT * FROM t qualify LIMIT 1",
		"SELECT * FROM t qualify CROSS JOIN u",
		"SELECT 1 FROM t qualify (id) WHERE qualify.id > 1",
		"SELECT qualify.id FROM t AS qualify",
		"SELECT id FROM t QUALIFY row_number() OVER (ORDER BY id) = 1",
		"SELECT 1 FROM t refresh",
		"SELECT 1 FROM t while",
	} {
		entities, _, status := TreeSitterParser{}.ParseWithStatus("migration.sql", "CREATE VIEW v AS "+query+";")
		if status.ParseError || countEntity(entities, "view", "v") != 1 {
			t.Errorf("%s: status=%+v, entities=%v", query, status, entityNames(entities))
		}
	}
}

func TestSQLQualifyAliasBoundaries(t *testing.T) {
	t.Parallel()
	// Force recovery in a file that also contains real filters, references,
	// literals and an explicit alias. Only the two implicit aliases need it.
	const src = `CREATE VIEW v AS SELECT qualify.id FROM t qualify WHERE qualify.id > 0;
SELECT 'FROM t qualify;', $$FROM t qualify;$$, "FROM t qualify;" FROM t AS qualify;
SELECT id FROM t QUALIFY row_number() OVER (ORDER BY id) = 1;
SELECT id FROM t QUALIFY (ranked) ORDER BY id;
SELECT id FROM t QUALIFY offset = 1;
SELECT qualify.id FROM qualify WHERE qualify.id > 0;
CREATE VIEW w AS SELECT * FROM u qualify;`
	entities, _, status := TreeSitterParser{}.ParseWithStatus("mixed.sql", src)
	if status.ParseError || countEntity(entities, "view", "v") != 1 || countEntity(entities, "view", "w") != 1 {
		t.Fatalf("mixed aliases and filters: status=%+v, entities=%v", status, entityNames(entities))
	}

	// Broadening the grammar to accept arbitrary keywords as aliases can
	// make USING look like an alias with a column list after a NATURAL JOIN.
	_, _, status = TreeSitterParser{}.ParseWithStatus("bad.sql", src+"SELECT * FROM a NATURAL JOIN b USING (id);")
	if !status.ParseError {
		t.Error("accepted USING after NATURAL JOIN")
	}
}

// compatibility.patch is the only reason ALTER TYPE accepts a qualified name:
// upstream v0.3.13 still takes a bare identifier there. A refresh that loses
// the patch would bring the error back for every enum change Prisma writes, so
// check the vendored parser directly, without the masking layer, and check the
// shape the patch promises: one object_reference carrying both parts.
func TestSQLGrammarAlterTypeTakesObjectReference(t *testing.T) {
	t.Parallel()
	src := []byte(`ALTER TYPE "public"."Status" ADD VALUE 'B';`)
	parser := sitter.NewParser()
	defer parser.Close()
	parser.SetLanguage(sqlgrammar.GetLanguage())
	tree, err := parser.ParseCtx(context.Background(), nil, src)
	if tree != nil {
		defer tree.Close()
	}
	if err != nil || tree == nil {
		t.Fatalf("parse failed: tree=%v err=%v", tree != nil, err)
	}
	root := tree.RootNode()
	if root.HasError() {
		t.Fatalf("vendored grammar rejects a schema-qualified ALTER TYPE: %s", root.String())
	}
	var alter *sitter.Node
	walkSQLTree(root, func(n *sitter.Node) {
		if alter == nil && n.Type() == "alter_type" {
			alter = n
		}
	})
	if alter == nil {
		t.Fatalf("no alter_type node: %s", root.String())
	}
	var ref *sitter.Node
	for i := 0; i < int(alter.NamedChildCount()); i++ {
		if child := alter.NamedChild(i); child.Type() == "object_reference" {
			ref = child
			break
		}
	}
	if ref == nil {
		t.Fatalf("alter_type has no object_reference: %s", alter.String())
	}
	schema, name := ref.ChildByFieldName("schema"), ref.ChildByFieldName("name")
	if schema == nil || name == nil || schema.Content(src) != `"public"` || name.Content(src) != `"Status"` {
		t.Fatalf("object_reference = %s, want schema \"public\" and name \"Status\"", ref.String())
	}
}

func walkSQLTree(n *sitter.Node, visit func(*sitter.Node)) {
	visit(n)
	for i := 0; i < int(n.NamedChildCount()); i++ {
		walkSQLTree(n.NamedChild(i), visit)
	}
}
