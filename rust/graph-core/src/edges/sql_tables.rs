//! A SQL table or view defines the row type consumed by a view, constraint or query.
//! Use the full profile's existing type-dependency family so impact follows it.
//! File endpoints own standalone statements, as for package initializers.
use super::*;

use crate::sql_catalog::{Catalog, Declaration, Target};

fn declaration<'a>(table: &'a Symbol, file: &'a File) -> Declaration<'a> {
    Declaration {
        target: Target {
            id: &table.id,
            file_path: &table.file_path,
        },
        view: table.kind == "view",
        qualified_name: &table.qualified_name,
        source: crate::syntax::sql_tables::declaration_text(
            file.content
                .get(table.source_start_byte..table.source_end_byte)
                .filter(|text| !text.is_empty())
                .and_then(|text| std::str::from_utf8(text).ok())
                .unwrap_or(&table.signature),
        ),
    }
}

fn catalog(inv: &Inventory) -> Catalog<'_> {
    Catalog::new(
        inv.files
            .iter()
            .filter(|f| !f.skip && f.language == "SQL")
            .flat_map(|f| {
                f.symbols
                    .iter()
                    .filter(|s| matches!(s.kind.as_str(), "table" | "view"))
                    .map(move |s| declaration(s, f))
            }),
    )
}

/// A dependency on the row type a table or view defines.
pub(crate) fn uses(from: &str, path: &str, target: Target<'_>, qualified: bool) -> Relation {
    Relation {
        record_type: "relation",
        from_id: from.into(),
        to_id: target.id.clone(),
        kind: "USES_TYPE".into(),
        confidence: if qualified { 0.95 } else { 0.8 },
        reason: "SQL table dependency".into(),
        relation_scope: if path == target.file_path {
            "file"
        } else if directory(path) == directory(target.file_path) {
            "module"
        } else {
            "workspace"
        }
        .into(),
        resolution: if qualified { "exact" } else { "name_only" }.into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        ..Default::default()
    }
}

pub(super) struct Tables<'a>(Catalog<'a>);

impl<'a> Tables<'a> {
    pub(super) fn catalog(&self) -> &Catalog<'a> {
        &self.0
    }

    pub(super) fn new(inv: &'a Inventory) -> Self {
        Self(catalog(inv))
    }
    pub(super) fn resolve(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
    ) -> Result<(), Diagnostic> {
        if self.0.reads().is_empty() {
            return Ok(());
        }
        let mut owners: Vec<_> = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "table" | "function" | "view"))
            .collect();
        owners.sort_by_key(|s| s.source_start_byte);
        let mut edges = Vec::<Relation>::new();
        let mut seen = HashMap::new();
        crate::syntax::sql_tables::references(f, |site| {
            let Some(target) = self.0.lookup(&site.table, &f.path, site.kind) else {
                return;
            };
            let (from, path) = if let Some(alter) = site.alter {
                let Some(owner) = self.0.lookup(&alter, &f.path, "sql_foreign_key") else {
                    return;
                };
                (owner.id, owner.file_path)
            } else {
                let i = owners.partition_point(|s| s.source_start_byte <= site.offset);
                let owner = owners[..i]
                    .last()
                    .filter(|s| s.source_end_byte > site.offset);
                // A migration may repeat a canonical table's self-reference.
                if site.kind == "sql_foreign_key"
                    && owner.is_none_or(|s| {
                        s.kind != "table"
                            || self
                                .0
                                .lookup(&declaration(s, f).key(), &f.path, site.kind)
                                .is_some_and(|t| t.id == target.id)
                    })
                {
                    return;
                }
                (owner.map_or(&f.id, |s| &s.id), f.path.as_str())
            };
            if from == target.id {
                return;
            }
            let index = *seen.entry((from, target.id)).or_insert_with(|| {
                let qualified = site.table.len() > 1;
                edges.push(uses(from, path, target, qualified));
                edges.len() - 1
            });
            append_evidence(
                &mut edges[index],
                Evidence::new(
                    site.kind,
                    &f.path,
                    site.line,
                    site.line,
                    &site.table.join("."),
                ),
            );
        })?;
        edges.into_iter().for_each(emit);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dependencies(full: bool, sources: &[(&str, &str)]) -> Vec<Relation> {
        links(full, sources, "USES_TYPE")
    }

    fn links(full: bool, sources: &[(&str, &str)], kind: &str) -> Vec<Relation> {
        let mut inv = Inventory {
            full,
            key: "local/sql".into(),
            ..Default::default()
        };
        for &(path, src) in sources {
            let mut f = File {
                id: format!("file:{path}"),
                path: path.into(),
                language: if path.ends_with(".rb") { "Ruby" } else { "SQL" }.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            let parsed = crate::parse(&f);
            assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
            f.symbols = crate::symbols::records(&inv.key, &f, parsed.entities);
            inv.files.push(f);
        }
        let mut edges = vec![];
        let failures = resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == kind {
                    edges.push(r)
                }
            },
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(failures.is_empty(), "{failures:?}");
        edges
    }

    #[test]
    fn ruby_query_owners_and_literal_mappings() {
        let sources = [
            ("schema.sql", "CREATE TABLE users(id int); CREATE TABLE orders(id int); CREATE VIEW active AS SELECT * FROM users;"),
            ("a.rb", "class Usr < ApplicationRecord\n  self.table_name = \"users\"\n  def all\n    connection.execute(<<~SQL)\n      SELECT * FROM orders\n      WHERE id = #{id}\n    SQL\n  end\n  def one; find_by_sql(\"SELECT * FROM active\"); end\n  def bad; find_by_sql(\"SELECT * FROM #{t}\"); end\n  def said; puts \"SELECT * FROM users\"; end\nend\n"),
        ];
        let mut rows: Vec<_> = dependencies(true, &sources)
            .into_iter()
            .filter(|r| r.from_id.contains(":Ruby:"))
            .map(|r| {
                format!(
                    "{} -> {}",
                    r.from_id.split(":a.rb:").last().unwrap(),
                    r.to_id.split(":schema.sql:").last().unwrap()
                )
            })
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            [
                "class:Usr -> table:users",
                "method:Usr.all -> table:orders",
                "method:Usr.one -> view:active"
            ]
        );
        assert!(dependencies(false, &sources).is_empty());
    }

    #[test]
    fn ruby_queries_keep_evidence_and_exclude_shadowed_or_test_tables() {
        let rows = dependencies(
            true,
            &[
                ("schema.sql", "CREATE TABLE entries(id int);"),
                ("schema_test.sql", "CREATE TABLE sample(id int);"),
                (
                    "read.rb",
                    r#"class Reader
  def run
    db.execute(%q{SELECT * FROM entries})
    db.execute("UPDATE entries SET id = 4")
    db.execute("SELECT * FROM sample")
    db.execute("WITH entries AS (SELECT 1) SELECT * FROM entries")
    db.execute("SELECT * FROM entries#{suffix}")
    logger.info("SELECT * FROM entries")
  end
end"#,
                ),
            ],
        );
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].evidence.len(), 2);
    }

    #[test]
    fn ruby_requests_follow_bindings_and_the_order_of_evaluation() {
        let mut paths: Vec<_> = links(
            true,
            &[(
                "read.rb",
                r#"class Reader
  BASE = "/api".freeze
  def run(client, cache, requests)
    path = "/list"
    HTTP.get(BASE + path)
    HTTP.get(("/nested"))
    HTTP.get("/ready?token=#{token}")
    HTTP.get("/orders/#{id}")
    HTTP.get("https://internal" + "/status")
    HTTP.get(ENV.fetch("/unknown"))
    client = client.get("/jobs")
    client.fetch("/wrong")
    client, cache = {}, ApiClient.new
    client.fetch("/hash")
    cache.fetch("/active")
    [1].each { |cache| cache = {} }
    cache.fetch("/still-active")
    [1].each { cache = {} }
    cache.fetch("/stale")
    requests.fetch("/pending")
    self.client.fetch("/explicit")
    Net::HTTP.start("internal") { |session| session.get("/open") }
    http = Net::HTTP.start("internal")
    http.post("/post", "body")
    Net::HTTP.get(URI.parse("https://internal/parsed"))
  end
end"#,
            )],
            "HTTP_CALLS",
        )
        .into_iter()
        .map(|r| r.to_id)
        .collect();
        paths.sort();
        let expected = [
            "/active",
            "/api/list",
            "/explicit",
            "/jobs",
            "/nested",
            "/open",
            "/orders/#{id}",
            "/parsed",
            "/post",
            "/ready",
            "/status",
            "/still-active",
        ]
        .map(|p| format!("external:route:{p}"));
        assert_eq!(paths, expected);
    }

    #[test]
    fn ruby_sql_creation_order_escapes_and_lazy_logs() {
        let rows = dependencies(
            true,
            &[
                (
                    "schema.sql",
                    "CREATE TABLE app.books(id int); CREATE TABLE authors(id int);",
                ),
                (
                    "read.rb",
                    r#"class Reader
  def local
    db.execute("CREATE TEMP TABLE books(id int); SELECT * FROM books")
    db.execute("SELECT * FROM app.books")
    db.execute("SELECT * FROM books")
  end
  def elsewhere
    db.execute("SELECT * FROM books")
    db.execute("CREATE TABLE archive.books(id int)")
  end
  def messages
    logger.debug { "SELECT * FROM authors" }
    logger.info do
      "SELECT * FROM authors"
    end
  end
  def escaped
    logger.info(db.execute("SELECT * FROM\sauthors"))
    db.execute("SELECT * FROM \x61uthors")
    db.execute("SELECT * FROM \u0061uthors")
  end
end"#,
                ),
            ],
        );
        let mut facts: Vec<_> = rows
            .iter()
            .map(|r| (r.from_id.rsplit(':').next().unwrap(), r.evidence.len()))
            .collect();
        facts.sort();
        assert_eq!(
            facts,
            [
                ("Reader.elsewhere", 1),
                ("Reader.escaped", 3),
                ("Reader.local", 1)
            ]
        );
    }

    #[test]
    fn ruby_sql_cleanup_precedes_comment_and_identifier_parsing() {
        let schema = r#"CREATE TABLE users(id int); CREATE TABLE audit(id int);
CREATE TABLE "active users"(id int); CREATE TABLE "active  users"(id int);"#;
        let src = r#"class Reader
  def collapse(db)
    db.execute("SELECT * FROM users -- note\n JOIN audit ON true".gsub(/\s+/, " "))
  end
  def expand(db)
    db.execute("SELECT * FROM users -- note\t JOIN audit ON true".tr("\t", "\n"))
  end
  def first(db)
    db.execute("SELECT * FROM users -- note\n JOIN audit ON true".sub(/\s+/, " "))
  end
  def chain(db)
    db.execute(("SELECT * FROM users --" + " note\n JOIN audit ON true").tr("\n", "\t").gsub("\t", " "))
  end
  def quoted(db)
    db.execute("SELECT '-- JOIN audit' FROM \"active  users\"".squish)
  end
  def unchanged(db)
    db.execute("SELECT * FROM users /* JOIN audit */".gsub("\t", " "))
  end
  def clean(db)
    db.execute(<<~SQL.squish)
      SELECT * FROM users -- remaining text
      JOIN audit ON true
    SQL
  end
end"#;
        let mut rows: Vec<_> = dependencies(true, &[("schema.sql", schema), ("reader.rb", src)])
            .into_iter()
            .filter(|r| r.from_id.contains(":Ruby:"))
            .map(|r| {
                format!(
                    "{} {}",
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap()
                )
            })
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            [
                "Reader.chain users",
                "Reader.clean users",
                "Reader.collapse users",
                "Reader.expand audit",
                "Reader.expand users",
                "Reader.first audit",
                "Reader.first users",
                "Reader.quoted active users",
                "Reader.unchanged users"
            ]
        );
    }

    #[test]
    fn ruby_sql_cleanup_keeps_statements_without_promoting_replacements() {
        let schema = "CREATE TABLE books(id int); CREATE TABLE notes(id int);";
        for expression in [
            r#"db.execute(<<-SQL.strip_heredoc)
      SELECT * FROM books
    SQL"#,
            r#"find_by_sql(<<~SQL.gsub(/\s+/, " "))
      SELECT * FROM books
    SQL"#,
            r#"db.execute("SELECT * FROM books".lstrip().rstrip.chomp)"#,
            r#"db.execute("SELECT * FROM books".tr("\n", " "))"#,
            r#"run_query(db, "SELECT * FROM books".dup, "SELECT * FROM notes")"#,
        ] {
            let src = format!("class Reader\n  def read(db)\n    {expression}\n  end\nend");
            let rows = dependencies(true, &[("schema.sql", schema), ("reader.rb", &src)]);
            assert_eq!(rows.len(), 1, "{expression}");
            assert!(rows[0].to_id.ends_with(":table:books"), "{expression}");
        }
        let src = r#"class Reader
  def read(db, key)
    db.execute("SELECT * FROM books".gsub("books", "notes"))
    db.execute("SELECT * FROM books".tr("b", "c"))
    db.execute("SELECT * FROM books".gsub(/\S+/, " "))
    db.execute("SELECT * FROM books".gsub(/\s+/, ""))
    db.execute("SELECT * FROM books".strip_heredoc(key))
    db.execute("SELECT * FROM books".chomp { key })
    db.execute(key, "SELECT * FROM notes".dup)
  end
end"#;
        assert!(dependencies(true, &[("schema.sql", schema), ("reader.rb", src)]).is_empty());
    }

    #[test]
    fn ruby_freeze_preserves_only_an_unmodified_receiver() {
        let sources = [
            ("schema.sql", "CREATE TABLE users(id int); CREATE TABLE books(id int); CREATE TABLE payload(id int);"),
            ("client.rb", r#"class Reader
  self.table_name = "users".freeze()
  def load(db, arg)
    HTTP.get("/users".freeze())
    HTTP.get("/plain".freeze)
    HTTP.get(("/nested".freeze()).freeze( # no arguments
    ))
    HTTP.get("/ignored".freeze(arg))
    HTTP.get("/proc".freeze(&arg))
    HTTP.get("/block".freeze { arg })
    HTTP.get("/other".reverse())
    db.execute("SELECT * ".freeze() + "FROM books".freeze)
    run_query(db, "SELECT * FROM users".freeze())
    db.execute("SELECT * FROM payload".freeze(arg))
    db.execute("SELECT * FROM payload".freeze { arg })
    db.execute("SELECT * FROM payload".reverse())
    run_query(db, "SELECT * FROM payload".strip(arg))
    db.execute(arg, "SELECT * FROM payload".freeze())
  end
end"#),
        ];
        let mut paths: Vec<_> = links(true, &sources, "HTTP_CALLS")
            .into_iter()
            .map(|r| r.to_id)
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "external:route:/nested",
                "external:route:/plain",
                "external:route:/users"
            ]
        );
        let mut reads: Vec<_> = dependencies(true, &sources)
            .into_iter()
            .map(|r| {
                format!(
                    "{} {}",
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap()
                )
            })
            .collect();
        reads.sort();
        assert_eq!(
            reads,
            ["Reader users", "Reader.load books", "Reader.load users"]
        );
    }

    #[test]
    fn ruby_request_contract_selects_verbs_and_targets() {
        let rows = links(
            true,
            &[(
                "reader.rb",
                r#"class Reader
  def load(cache, client, verb, path, flag)
    HTTPX.options("HTTPS://internal/users")
    httpx.trace("/inspect")
    api = HTTPX.with(headers: {})
    api.get("one", "two", headers: {location: "/header"})
    api.request(:post, "https://internal/create", "https://internal/save", body: "/body")
    HTTPX.put("/first-write", "/second-write", headers: {location: "/header"})
    api.request("head", ["/three", "/four"])
    api.request([:get, "/five"], [:put, "/six", {body: "/payload"}])
    http = Faraday.new(url: "https://internal/")
    http.get("catalog")
    http.get(["users", "all"].join("/"))
    http.get(URI.join("https://internal/api/", "details"))
    http.get(URI.join("https://internal/base/", path))
    http.post("../submit", "/body")
    mixed = flag ? HTTPX : http
    mixed.get("/first", "/header")
    http.fetch("relative", "/default")
    client.fetch("token", "/default")
    @client.get("user:42")
    client.delete("session")
    copy = client
    copy.get("key")
    copy.get("HtTPs://internal/absolute")
    choice = flag ? http : client
    choice.get("ambiguous")
    choice.get("/shared")
    client.request(verb, "/unknown")
    client.get(path, "/header")
    cache.fetch("/key", "/default")
    api = {}
    api.fetch("/shadow")
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut details = rows
            .iter()
            .map(|r| r.evidence[0].detail.as_str())
            .collect::<Vec<_>>();
        details.sort_unstable();
        assert_eq!(
            details,
            [
                "GET /absolute",
                "GET /api/details",
                "GET /first",
                "GET /five",
                "GET /shared",
                "GET catalog",
                "GET one",
                "GET relative",
                "GET two",
                "GET users/all",
                "HEAD /four",
                "HEAD /three",
                "OPTIONS /users",
                "POST ../submit",
                "POST /create",
                "POST /save",
                "PUT /first-write",
                "PUT /second-write",
                "PUT /six",
                "TRACE /inspect"
            ]
        );
    }

    #[test]
    fn ruby_only_class_gets_accept_a_host_before_the_path() {
        let rows = links(
            true,
            &[(
                "client.rb",
                r#"class Download
  def read(host, path, client)
    Net::HTTP.get("internal", "/users")
    ::Net::HTTP.get_response(host, "/news", 8080)
    klass = Net::HTTP
    target = "/jobs"
    klass.get host, target
    Net::HTTP.get_response(URI.parse("https://internal/status"), {"X" => "/header"})
    Net::HTTP.get(URI(path), "/header")
    Net::HTTP.get(host, path)
    Net::HTTP.new("internal").get(path, "/header")
    Net::HTTP.post(path, "/payload")
    Net::HTTP.put(path, "/payload")
    client.fetch(path, "/default")
    client.get_response(path, "/header")
    client.patch(path, "/payload")
    client.delete(path, "/header")
    client.head(path, "/header")
    klass = {}
    klass.fetch(host, "/key")
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut paths: Vec<_> = rows.into_iter().map(|r| r.to_id).collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "external:route:/jobs",
                "external:route:/news",
                "external:route:/status",
                "external:route:/users"
            ]
        );
    }

    #[test]
    fn ruby_lazy_messages_follow_receivers_without_hiding_queries() {
        let rows = dependencies(
            true,
            &[
                (
                    "schema.sql",
                    "CREATE TABLE users(id int); CREATE TABLE notes(id int);",
                ),
                (
                    "read.rb",
                    r#"class Read
  def messages
    App.logger.tagged("read").tagged("db").debug { "SELECT * FROM notes" }
    (log_for(self)).info { "SELECT * FROM notes" }
    logger_for(self).warn do
      "SELECT * FROM notes"
    end
  end
  def trace
    Tracing.with(logger).trace { db.select_rows("SELECT * FROM users") }
  end
  def inspect
    App.logger.tagged("db").debug { db.select_all("SELECT * FROM users") }
  end
end"#,
                ),
            ],
        );
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|r| r.to_id.ends_with(":users")));
    }

    #[test]
    fn ruby_quoted_queries_and_executable_blocks_keep_reads() {
        let rows = dependencies(
            true,
            &[
                (
                    "schema.sql",
                    "CREATE TABLE users(id int); CREATE TABLE notes(id int);",
                ),
                (
                    "reader.rb",
                    r#"class Reader
  def quoted
    db.execute('SELECT * FROM users WHERE name = \'active\'')
    db.execute('SELECT * FROM \x6eotes')
  end
  def span
    Tracing.trace("db") { conn.select_all("SELECT * FROM users") }
    App.logger.trace { "SELECT * FROM notes" }
  end
  def handler
    error do
      conn.select_rows("SELECT * FROM users")
    end
    @logger.error { "SELECT * FROM notes" }
  end
end"#,
                ),
            ],
        );
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows.iter().all(|r| r.to_id.ends_with(":users")));
    }

    #[test]
    fn ruby_literal_joins_require_every_item_and_separator() {
        let mut paths: Vec<_> = links(
            true,
            &[(
                "client.rb",
                r#"class Client
  def read(id)
    HTTP.get(["/api", "users"].join("/"))
    HTTP.get(['/it\'s/', 'here'].join)
    HTTP.get(["/other", id].join("/"))
    HTTP.get(["/prefix", "suffix"].join(id))
    cache.fetch(["/not", "http"].join("/"))
  end
end"#,
            )],
            "HTTP_CALLS",
        )
        .into_iter()
        .map(|r| r.to_id)
        .collect();
        paths.sort();
        assert_eq!(
            paths,
            ["external:route:/api/users", "external:route:/it's/here"]
        );
    }

    #[test]
    fn ruby_outbound_literal_does_not_call_its_own_container() {
        let sources = [(
            "requests.rb",
            r#"class Source
  def load(client)
    client.get("/jobs")
    client.post("/uploads", "body")
  end
end
class Endpoint
  def routes
    get("/jobs") { serve }
    post("/uploads") { store }
  end
end"#,
        )];
        for full in [false, true] {
            let routes = links(full, &sources, "HANDLES_ROUTE");
            assert!(
                routes
                    .iter()
                    .any(|r| r.from_id.ends_with(":Endpoint.routes") && r.to_id.ends_with("/jobs")),
                "{routes:?}"
            );
            assert!(
                routes.iter().all(|r| !r.from_id.contains(":Source")),
                "{routes:?}"
            );
        }
        assert_eq!(links(true, &sources, "HTTP_CALLS").len(), 2);
    }

    #[test]
    fn ruby_test_bodies_can_query_even_when_their_label_is_prose() {
        let rows = dependencies(
            true,
            &[
                (
                    "schema.sql",
                    "CREATE TABLE books(id int); CREATE TABLE labels(id int);",
                ),
                (
                    "reader_test.rb",
                    r#"class ReaderTest
  test "SELECT * FROM labels" do
    rows = conn.select_all("SELECT * FROM books")
    logger.debug { "SELECT * FROM labels" }
  end
end"#,
                ),
            ],
        );
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].to_id.ends_with(":books"));
    }

    #[test]
    fn ruby_client_factories_and_conditional_initialization() {
        let mut paths: Vec<_> = links(
            true,
            &[(
                "configured.rb",
                r#"class Delivery
  def perform
    http = HTTP.persistent("https://internal")
    http.get("/users")
    @http ||= Net::HTTP.new("internal", 80)
    @http.get("/memo")
    svc = HTTP.headers("Accept" => "text/plain").timeout(3)
    svc.get("/configured")
    client = {}
    client ||= ApiClient.new
    client.fetch("/cache")
    bag = Store.persistent("internal")
    bag.fetch("/unknown")
  end
end"#,
            )],
            "HTTP_CALLS",
        )
        .into_iter()
        .map(|r| r.to_id)
        .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "external:route:/configured",
                "external:route:/memo",
                "external:route:/users"
            ]
        );
    }

    #[test]
    fn ruby_http_clients_follow_bound_receivers_through_configuration() {
        let rows = links(
            true,
            &[(
                "reader.rb",
                r#"class Reader
  def read
    HTTPX.get("https://internal/users")
    api = ::HTTPX
    api.with(headers: {}).get("/alias")
    HTTPX.plugin(:retries).post("/send", body: "/body")
    api = {}
    api.fetch("/key")
    cache.with(headers: {}).get("/cache")
    HTTPX.get("/inner").get("/result")
    Other::HTTPX.fetch("/other")
  end
end
class Local
  HTTPX = {}
  def read
    HTTPX.fetch("/local")
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/alias",
                "external:route:/inner",
                "external:route:/send",
                "external:route:/users"
            ]
        );
    }

    #[test]
    fn ruby_loop_and_cleanup_writes_reach_following_requests() {
        let rows = links(
            true,
            &[(
                "reader.rb",
                r#"class Reader
  def read(ok, rows)
    begin
      api = HTTP.new
      while ok
        break
      end
    end while ok
    begin
      path = "/ready"
    end until ok
    api.get(path)
    until ok
      maybe = HTTP.new
    end
    maybe.fetch("/skipped")
    other = HTTP.new while ok
    other.fetch("/modifier")
    for item in rows
      late = HTTP.new
    end
    late.fetch("/for")
    begin
      next if ok
      choice = HTTP.new
    end until ok
    choice.fetch("/early")
    http = HTTP.new
    for http in rows
      http.fetch("/item")
    end
    http.fetch("/after")
    begin
      http = {}
    rescue
      http = {}
    ensure
      http = Net::HTTP.new("internal", 80)
    end
    http.get("/users")
    begin
      http = HTTP.new
    rescue
      http = HTTP.new
    ensure
      http = {}
    end
    http.fetch("/key")
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(routes, ["external:route:/ready", "external:route:/users"]);
    }

    #[test]
    fn ruby_statement_arguments_exclude_bound_values_and_options() {
        let schema =
            "CREATE TABLE audit(id int); CREATE TABLE users(id int); CREATE TABLE books(id int);";
        for (call, expected) in [
            (
                r#"conn.exec_params("INSERT INTO audit(body) VALUES ($1)", ["SELECT * FROM users"])"#,
                "audit",
            ),
            (
                r#"db.exec_query("SELECT * FROM books", "SELECT * FROM users", [{sql: "SELECT * FROM users"}])"#,
                "books",
            ),
            (
                r#"db.execute("SELECT * FROM books", {params: [{query: "SELECT * FROM users"}]})"#,
                "books",
            ),
            (
                r#"db.execute(sql: "SELECT * FROM books", params: {sql: "SELECT * FROM users"})"#,
                "books",
            ),
            (
                r#"find_by_sql(["SELECT * FROM books WHERE id = ?", "SELECT * FROM users"])"#,
                "books",
            ),
            (
                r#"conn.prepare("SELECT * FROM users", "SELECT * FROM books")"#,
                "books",
            ),
            (r#"conn.prepare("SELECT * FROM books")"#, "books"),
            (
                r#"conn.exec_prepared("SELECT * FROM users", [db.select_value("SELECT id FROM books")])"#,
                "books",
            ),
            (
                r#"db.update("UPDATE books SET id = ?", "SELECT * FROM users")"#,
                "books",
            ),
            (
                r#"db.select_all(stmt, "SELECT * FROM users", [db.execute("SELECT * FROM books")])"#,
                "books",
            ),
            (
                r#"conn.exec_params(<<~SQL, [<<~VALUE])
SELECT * FROM books
SQL
SELECT * FROM users
VALUE"#,
                "books",
            ),
        ] {
            let src = format!("class Reader\n  def run(stmt)\n    {call}\n  end\nend");
            let rows = dependencies(true, &[("schema.sql", schema), ("reader.rb", &src)]);
            assert_eq!(rows.len(), 1, "{call}");
            assert!(
                rows[0].to_id.ends_with(&format!(":table:{expected}")),
                "{call}"
            );
        }
    }

    #[test]
    fn ruby_wrappers_accept_later_statements_without_promoting_binds() {
        let schema = "CREATE TABLE users(id int); CREATE TABLE payload(id int);";
        for call in [
            r#"run_query(conn, "SELECT * FROM users")"#,
            r#"exec_sql(conn, "SELECT * FROM users", ["SELECT * FROM payload"])"#,
            r#"reader.query_rows("label", conn, ("SELECT * FROM users").freeze, "SELECT * FROM payload")"#,
            r#"send_statement(conn, sql: "SELECT * FROM users", params: {sql: "SELECT * FROM payload"})"#,
            r#"run_query(conn, "SELECT * FROM " + "users", [{query: "SELECT * FROM payload"}])"#,
            r#"run_query(conn, <<~SQL, ["SELECT * FROM payload"])
SELECT * FROM users
SQL"#,
            r#"run_query(conn, stmt, [db.select_rows("SELECT * FROM users"), "SELECT * FROM payload"])"#,
        ] {
            let src = format!("class Reader\n  def run(conn, stmt)\n    {call}\n  end\nend");
            let rows = dependencies(true, &[("schema.sql", schema), ("reader.rb", &src)]);
            assert_eq!(rows.len(), 1, "{call}");
            assert!(rows[0].to_id.ends_with(":table:users"), "{call}");
        }
        let src = r#"class Reader
  def read(conn, stmt)
    conn.exec_params(stmt, ["SELECT * FROM payload"])
    conn.execute(stmt, "SELECT * FROM payload")
    conn.exec_query(stmt, "SELECT * FROM payload", [{query: "SELECT * FROM payload"}])
    conn.select_all(stmt, "SELECT * FROM payload")
    find_by_sql([stmt, "SELECT * FROM payload"])
    run_query(conn, stmt, ["SELECT * FROM payload"])
  end
end"#;
        assert!(dependencies(true, &[("schema.sql", schema), ("reader.rb", src)]).is_empty());
    }

    #[test]
    fn ruby_matcher_text_is_distinct_from_evaluated_queries() {
        let rows = dependencies(
            true,
            &[
                (
                    "schema.sql",
                    "CREATE TABLE users(id int); CREATE TABLE events(id int);",
                ),
                (
                    "reader_spec.rb",
                    r#"class Reader
  def read(result)
    expect(result).to eq("SELECT * FROM users")
    expect(result).not_to include("SELECT * FROM users")
    expect(result).to_not match("SELECT * FROM users")
    is_expected.to eq("SELECT * FROM users")
    expect(result).to eq(db.execute("SELECT * FROM events"))
  end
end"#,
                ),
            ],
        );
        assert_eq!(rows.len(), 1);
        assert!(rows[0].to_id.ends_with(":table:events"));
    }

    #[test]
    fn ruby_arm_exits_and_captures_respect_nested_control_flow() {
        let rows = links(
            true,
            &[(
                "reader.rb",
                r#"class Reader
  def read(items, a, ok)
    conn = HTTP.new
    if a
      items.each { conn = {} }
    else
      conn.fetch("/sibling")
    end
    conn.fetch("/captured")
    conn = HTTP.new
    case a
    when 1 then items.each { |conn| conn = {} }
    when 2 then items.each { conn = HTTP.new }
    end
    conn.fetch("/preserved")
    if a
      conn = {}
      while ok
        break
      end
    else
      conn = HTTP.new
    end
    conn.fetch("/break")
    if a
      conn = HTTP.new
      until ok
        break
      end
    else
      conn = {}
    end
    conn.fetch("/reverse")
    if a
      conn = {}
      for item in items
        next
      end
    else
      conn = HTTP.new
    end
    conn.fetch("/next")
    if a
      conn = {}
      ok or return
    else
      conn = HTTP.new
    end
    conn.fetch("/conditional")
    if a
      conn = {}
      return if ok
    else
      conn = HTTP.new
    end
    conn.fetch("/modifier")
    if a
      conn = {}
      return
    else
      conn = HTTP.new
    end
    conn.fetch("/direct")
    while ok
      if a
        conn = {}
        break
      end
    end
    conn.fetch("/loop-write")
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/direct",
                "external:route:/preserved",
                "external:route:/sibling"
            ]
        );
    }

    #[test]
    fn ruby_requests_merge_only_reachable_agreeing_bindings() {
        let rows = links(
            true,
            &[(
                "clients.rb",
                r#"class ClientPaths
  def load(a, b)
    if a
      conn = Net::HTTP.new("internal", 443)
    else
      conn = Net::HTTP.new("internal", 80)
    end
    conn.get("/agree")
    case b
    when 1 then conn = {}
    when 2 then conn.get("/sibling")
    else conn = Net::HTTP.new("internal")
    end
    conn.get("/ambiguous")
    if a
      conn = {}
    else
      conn = HTTP.persistent("internal")
    end
    conn.fetch("/mixed")
    if a
      conn = HTTP.persistent("internal")
    else
      conn = {}
    end
    conn.get("/reverse")
    conn = HTTP.new
    conn.get("/rebound")
    conn = {} unless a
    conn.get("/missing-else")
    @http = Net::HTTP.new("internal") unless @http
    @http.get("/memo")
    @client = {}
    @client = HTTP.new unless @client
    @client.fetch("/shadow")
    if a
      if b
        remote = HTTP.new
      else
        return
      end
    elsif b
      remote = HTTP.new
    else
      return
    end
    remote.get("/nested")
    list.each { |remote| remote.fetch("/local") }
    remote.get("/outer")
    path = a ? "/choice" : "/choice"
    agent = if b then HTTP.new else HTTP.new end
    agent.get(path)
    maybe = b ? HTTP.new : {}
    maybe.get("/unknown")
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut targets = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        targets.sort();
        assert_eq!(
            targets,
            [
                "external:route:/agree",
                "external:route:/choice",
                "external:route:/memo",
                "external:route:/nested",
                "external:route:/outer",
                "external:route:/rebound",
                "external:route:/sibling",
            ]
        );
    }

    #[test]
    fn ruby_client_bindings_keep_variable_kinds_and_scopes_distinct() {
        let rows = links(
            true,
            &[(
                "calls.rb",
                r#"$shared = Net::HTTP
class Reader
  @@transport = HTTP.persistent("https://internal")
  @@client = {}
  def load(host, choice)
    http = {}
    @http = {}
    @@http = Net::HTTP.new("internal", 80)
    $http = (Net::HTTP.new("internal", 80))
    http.fetch("/local-key")
    @http.fetch("/instance-key")
    @@client.fetch("/class-key")
    @@http.get("/class")
    $http.get("/global")
    @@transport.get("/declared")
    $shared.get_response(host, "/host")
    $connection = $shared.new("internal", 80)
    $connection.get("/connection")
    @@factory = $shared
    @@factory.new("internal", 80).get("/factory")
    @@transport.new.fetch("/not-a-class")
    @@http, $http = {}, @@http
    @@http.fetch("/replaced")
    $http.fetch("/copied")
    $http = choose
    $http.get("/dynamic")
    $http = choice ? HTTP.new : {}
    $http.get("/ambiguous")
    $http = "/literal"
    $http.fetch("/string")
    @@http ||= HTTP.new
    @@http.fetch("/retained")
    @@http = HTTP.new
    items.each { |http| http.fetch("/shadow"); @@http = {} }
    @@http.get("/capture")
    $agent = HTTP.new
    $agent = {} if choice
    $agent.fetch("/maybe")
    @@route = "/path"
    $request = HTTP.new
    $request.get(@@route)
  end
  def other
    $request.fetch("/method-leak")
    @@transport.fetch("/still-bound")
  end
end
class Sibling
  def load
    @@transport.fetch("/class-leak")
    $shared.start("internal") { |conn| conn.fetch("/session") }
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/class",
                "external:route:/connection",
                "external:route:/copied",
                "external:route:/declared",
                "external:route:/factory",
                "external:route:/global",
                "external:route:/host",
                "external:route:/path",
                "external:route:/session",
                "external:route:/still-bound",
            ]
        );
    }

    #[test]
    fn ruby_requests_unwrap_single_expressions_and_distinguish_missing_constants() {
        let rows = links(
            true,
            &[(
                "reader.rb",
                r#"module App
  HIDDEN = "/outer"
  class Reader
    def load
      http = (Net::HTTP.new("api.example", 80))
      http.get("/users")
      ((HTTP)).get(API_BASE + "/accounts")
      HTTP.get("/groups/" + DEFAULT_ID)
      HTTP.get("/search?key=" + Config::KEY)
      ((Net::HTTP)).get(host, (Config::BASE) + "/clients")
      ((Net::HTTP)).start("internal") { |s| (s).fetch("/session") }
      (CLIENT).get((LOCAL) + "/full")
      HTTP.get((URI).parse(("/stack/" + (Missing::CODE))))
      HTTP.get(([(LOCAL), ("list")]).join(("/")))
      HTTP.get(HIDDEN + "/invalid")
      HTTP.get("/conflict/" + MIXED)
      HTTP.get(PATH + "/module")
      HTTP.get(MISSING)
      HTTP.get([MISSING, "/fragment"].join)
      partial = MISSING + "/not-a-binding"
      HTTP.get(partial)
      invalid = (HTTP.new; {})
      invalid.get("/sequence")
      (http.get("/inner")).get("/result")
    end
    CLIENT = ((HTTP.persistent("https://internal")))
    LOCAL = "/base"
    HIDDEN = choose
    MIXED = "/a"
    MIXED = "/b"
    module PATH
    end
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/accounts",
                "external:route:/base/full",
                "external:route:/base/list",
                "external:route:/clients",
                "external:route:/groups/",
                "external:route:/inner",
                "external:route:/search?key=",
                "external:route:/session",
                "external:route:/stack/",
                "external:route:/users",
            ]
        );
    }

    #[test]
    fn ruby_constant_defaults_and_sessions_share_method_scope() {
        let rows = links(
            true,
            &[(
                "feed.rb",
                r#"module Library
  PATH = "/outer"
  class Defaults
    def read(client: CLIENT, path: PATH)
      client.get(path)
      TRANSPORT.start("internal") { |conn| conn.fetch(PATH + "/session") }
    end
    PATH = "/defaults"
    CLIENT = HTTP.persistent("https://internal")
    TRANSPORT = Net::HTTP
  end
  class Nested
    def show
      HTTP.get(PATH)
    end
    module PATH
    end
  end
  class Changed
    def load
      HTTP.get(PATH)
    end
    PATH = "/original"
  end
  Changed::PATH = choose
end
class Other
  def load
    HTTP.get(PATH)
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/defaults",
                "external:route:/defaults/session"
            ]
        );
    }

    #[test]
    fn ruby_method_constants_respect_lexical_owners_and_execution_order() {
        let rows = links(
            true,
            &[(
                "feed.rb",
                r#"ROOT = "/root"
module Service
  PATH = "/outer"
  class Feed
    def load
      HTTP.get(PATH)
      HTTP.post(URI.parse(PATH + "/send"), "")
      HTTP.get([PATH, "item"].join(SEP))
      TRANSPORT.get(host, PATH + "/host")
      agent = CLIENT
      agent.fetch(PATH + "/alias")
      HTTP.get(::ROOT)
      HTTP.get(Service::PATH)
    end
    PATH = "/inner".freeze
    SEP = "/"
    TRANSPORT = Net::HTTP
    CLIENT = HTTP.persistent("https://internal")
  end
  class Other
    def self.list
      HTTP.get(PATH)
    end
  end
  class Hidden
    def load
      HTTP.get(PATH)
      HTTP.get(PATH + "/invalid")
    end
    PATH = lookup
  end
  class Conditional
    def load
      HTTP.get(PATH)
    end
    PATH = "/conditional" if enabled
  end
end
class Reopened
  def load
    HTTP.get(LINK)
  end
end
class Reopened
  LINK = "/reopened"
end
class Reassigned
  LINK = "/first"
  def load
    HTTP.get(LINK)
  end
  LINK = "/last"
end
class HiddenClient
  def load
    HTTP.get("/not-a-client")
  end
  HTTP = {}
end
module Immediate
  HTTP.get(LATER)
  LATER = "/later"
  HTTP.get(LATER)
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/inner",
                "external:route:/inner/alias",
                "external:route:/inner/host",
                "external:route:/inner/item",
                "external:route:/inner/send",
                "external:route:/later",
                "external:route:/outer",
                "external:route:/outer",
                "external:route:/reopened",
                "external:route:/root",
            ]
        );
    }

    #[test]
    fn ruby_required_keywords_follow_method_receiver_rules() {
        let rows = links(
            true,
            &[(
                "feed.rb",
                r#"class Feed
  def load(http:, client:, cache:)
    http.get("/users")
    client.fetch("/list")
    cache.fetch("/key")
    http = {}
    http.fetch("/shadowed")
  end
  def self.show(api_client:)
    api_client.get("/details")
  end
  def defaults(http: {}, client: nil, svc: HTTP.persistent("https://internal"))
    http.get("/hash")
    client.fetch("/nil")
    svc.get("/known")
  end
  def extras(*client, **http, &http_client)
    client.fetch("/array")
    http.fetch("/options")
    http_client.get("/block")
    each { |api_client:| api_client.fetch("/yielded") }
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/details",
                "external:route:/known",
                "external:route:/list",
                "external:route:/users",
            ]
        );
    }

    #[test]
    fn ruby_fetch_uses_the_receiver_at_the_call() {
        let rows = links(
            true,
            &[(
                "consumer.rb",
                r#"class Consumer
  def show(client, cache)
    alias_client = client
    alias_client.fetch("/jobs")
    cache.fetch("https://cache.invalid/key")
    ENV.fetch("/env")
    {}.fetch("/hash")
    list.each { |client| client.fetch("/shadow") }
    client.fetch("/real")
    client = Hash.new
    client.fetch("/changed")
    HTTP.post("/save", ENV.fetch("TOKEN"))
  end
end"#,
            )],
            "HTTP_CALLS",
        );
        let mut routes = rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>();
        routes.sort();
        assert_eq!(
            routes,
            [
                "external:route:/jobs",
                "external:route:/real",
                "external:route:/save"
            ]
        );
    }

    #[test]
    fn values_bindings_shadow_only_unqualified_reads_in_their_scope() {
        for query in [
            "WITH ready(id) AS (VALUES (1)) SELECT * FROM ready;",
            "WITH ready AS (SELECT 1) SELECT * FROM ready;",
            "WITH ready(id) AS (/* source */ values(1), (2)) SELECT * FROM ready;",
            "WITH first_row AS (VALUES(1)), ready AS (VALUES(2)) SELECT * FROM ready;",
            "WITH RECURSIVE ready(id) AS (VALUES(1)) SELECT * FROM ready;",
        ] {
            let file = File {
                path: "query.sql".into(),
                language: "SQL".into(),
                content: format!("{query} SELECT * FROM ready;").into_bytes(),
                ..Default::default()
            };
            let mut reads = Vec::new();
            crate::syntax::sql_tables::references(&file, |site| reads.push(site.offset)).unwrap();
            assert_eq!(reads, [query.len() + " SELECT * FROM ".len()], "{query}");
        }
        let file = File {
            path: "qualified.sql".into(),
            language: "SQL".into(),
            content: b"WITH ready AS (VALUES(1)) SELECT * FROM ready JOIN app.ready ON true;"
                .to_vec(),
            ..Default::default()
        };
        let mut names = Vec::new();
        crate::syntax::sql_tables::references(&file, |site| names.push(site.table)).unwrap();
        assert_eq!(names, [vec!["app", "ready"]]);
    }

    #[test]
    fn fixture_constraints_cannot_modify_production_owners() {
        let tables = "CREATE TABLE parent (id int); CREATE TABLE logs (id int PRIMARY KEY);";
        let alter = "ALTER TABLE parent ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES logs(id);";
        let schema = ("schema.sql", tables);
        for path in ["fixtures/demo.sql", "db/demo_test.sql", "db/demo.spec.sql"] {
            assert!(dependencies(true, &[schema, (path, alter)]).is_empty());
            let fixture = format!("{tables} {alter}");
            let edges = dependencies(true, &[schema, (path, &fixture), ("production.sql", alter)]);
            assert_eq!(edges.len(), 2, "{edges:?}");
            for (owner, source) in [(path, path), ("schema.sql", "production.sql")] {
                assert!(
                    edges.iter().any(|edge| edge.from_id.contains(owner)
                        && edge.to_id.contains(owner)
                        && edge.to_id.ends_with(":logs")
                        && edge.evidence.len() == 1
                        && edge.evidence[0].file_path == source),
                    "{edges:?}"
                );
            }
        }
    }

    #[test]
    fn foreign_keys_never_cross_between_fixture_and_production_schemas() {
        let logs = "CREATE TABLE logs (id int PRIMARY KEY);";
        let children = "CREATE TABLE inline_child (id int REFERENCES logs(id));
            CREATE TABLE altered (id int);
            ALTER TABLE altered ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES logs(id);";
        for (source, other) in [
            ("fixtures/child.sql", "schema.sql"),
            ("schema.sql", "tests/child.sql"),
        ] {
            let same = if source == "schema.sql" {
                "db/logs.sql"
            } else {
                "tests/logs.sql"
            };
            assert!(dependencies(true, &[(source, children), (other, logs)]).is_empty());
            let edges = dependencies(true, &[(source, children), (other, logs), (same, logs)]);
            assert_eq!(edges.len(), 2, "{edges:?}");
            assert!(edges
                .iter()
                .all(|e| e.from_id.contains(source) && e.to_id.contains(same)));
            let ambiguous = format!("{children} {logs}");
            assert!(
                dependencies(true, &[(source, &ambiguous), (same, logs), (other, logs)]).is_empty()
            );
        }
    }

    #[test]
    fn quoted_column_aliases_do_not_mask_unquoted_procedures() {
        for body in [
            "SELECT name AS 'Customer' FROM dbo.clients;",
            "BEGIN SELECT name AS 'Customer' FROM dbo.clients; DELETE FROM dbo.clients; END;",
        ] {
            let statement = format!("CREATE PROCEDURE fetch_clients AS {body}");
            let edges = dependencies(
                true,
                &[
                    ("schema.sql", "CREATE TABLE dbo.clients (name text);"),
                    ("procedure.sql", &statement),
                ],
            );
            let edge = edges
                .iter()
                .find(|r| {
                    r.from_id.ends_with(":function:fetch_clients")
                        && r.to_id.ends_with(":table:dbo.clients")
                })
                .unwrap_or_else(|| panic!("{body}: {edges:#?}"));
            assert_eq!(edge.evidence[0].kind, "sql_read");
            if body.contains("DELETE") {
                assert!(edge.evidence.iter().any(|e| e.kind == "sql_write"));
            }
        }
    }

    #[test]
    fn table_impact_includes_constraints_views_routines_and_statements() {
        let files = [
            (
                "schema.sql",
                "CREATE TABLE app.accounts (id int primary key); CREATE TABLE unused (id int);
CREATE TABLE entries (aid int REFERENCES app.accounts(id));
CREATE TABLE audit (id int, account_id int, FOREIGN KEY(account_id) REFERENCES app.accounts(id));
CREATE VIEW visible AS SELECT a.id FROM app.accounts a JOIN entries e ON e.aid = a.id;",
            ),
            (
                "queries.sql",
                "SELECT * FROM app.accounts;
INSERT INTO app.accounts(id) VALUES (1);
UPDATE app.accounts SET id = 3;
DELETE FROM app.accounts;",
            ),
            (
                "routine.sql",
                "CREATE FUNCTION balance() RETURNS int AS $body$
 SELECT count(*) FROM app.accounts;
$body$ LANGUAGE SQL;
CREATE PROCEDURE clear_accounts() AS $$
BEGIN
 DELETE FROM app.accounts;
END
$$ LANGUAGE PLPGSQL;",
            ),
        ];
        assert!(dependencies(false, &files).is_empty());
        let edges = dependencies(true, &files);
        assert_eq!(edges.len(), 7, "{edges:#?}");
        let incoming = edges
            .iter()
            .filter(|r| r.to_id.ends_with(":table:app.accounts"))
            .collect::<Vec<_>>();
        assert_eq!(incoming.len(), 6);
        for (from, kind, line) in [
            (":table:entries", "sql_foreign_key", 2),
            (":table:audit", "sql_foreign_key", 3),
            (":view:visible", "sql_read", 4),
            (":function:balance", "sql_read", 2),
            (":function:clear_accounts", "sql_write", 6),
            ("file:queries.sql", "sql_read", 1),
        ] {
            let edge = incoming.iter().find(|r| r.from_id.ends_with(from)).unwrap();
            assert_eq!(edge.evidence[0].kind, kind);
            assert_eq!(edge.evidence[0].start_line, line);
        }
        let dml = incoming
            .iter()
            .find(|r| r.from_id == "file:queries.sql")
            .unwrap();
        assert_eq!(dml.evidence.len(), 4);
        assert!(dml.evidence[1..].iter().all(|e| e.kind == "sql_write"));
        assert!(edges
            .iter()
            .any(|r| r.from_id.ends_with(":view:visible") && r.to_id.ends_with(":table:entries")));
        assert!(!edges.iter().any(|r| r.to_id.ends_with(":table:unused")));
    }

    #[test]
    fn scope_qualification_and_non_query_text_do_not_create_phantom_uses() {
        let edges = dependencies(
            true,
            &[
                (
                    "a.sql",
                    "CREATE TABLE a.items (id int); CREATE TABLE b.items (id int);
CREATE TABLE unused (id int); CREATE TABLE child (id int);",
                ),
                (
                    "b.sql",
                    r#"ALTER TABLE child ADD CONSTRAINT fk FOREIGN KEY(id) REFERENCES "a".items(id);
SELECT 'FROM unused'; -- JOIN unused
/* UPDATE unused */ SELECT * FROM items;
WITH unused AS (SELECT id FROM b.items) SELECT * FROM unused;
SELECT * FROM unused();
CREATE FUNCTION f() RETURNS int AS $$ SELECT 'FROM unused'; $$ LANGUAGE SQL;
CREATE FUNCTION g() RETURNS int AS 'SELECT id FROM A.Items' LANGUAGE SQL;"#,
                ),
            ],
        );
        assert_eq!(edges.len(), 3, "{edges:#?}");
        assert!(edges.iter().any(|r| r.from_id.ends_with(":table:child")
            && r.to_id.ends_with(":table:a.items")
            && r.evidence[0].file_path == "b.sql"));
        assert!(edges
            .iter()
            .any(|r| r.from_id == "file:b.sql" && r.to_id.ends_with(":table:b.items")));
        assert!(edges
            .iter()
            .any(|r| r.from_id.ends_with(":function:g") && r.to_id.ends_with(":table:a.items")));
    }

    #[test]
    fn cte_shadows_table_only_in_its_own_scope() {
        let edges = dependencies(
            true,
            &[(
                "cte.sql",
                "CREATE TABLE items (id int);
WITH items AS (SELECT id FROM items) SELECT * FROM items;
WITH items AS (SELECT 1 AS id) SELECT * FROM items;
SELECT * FROM items;",
            )],
        );
        assert_eq!(edges.len(), 1);
        assert_eq!(
            edges[0]
                .evidence
                .iter()
                .map(|e| e.start_line)
                .collect::<Vec<_>>(),
            [2, 4]
        );
    }

    #[test]
    fn canonical_schema_wins_over_migrations_in_any_order() {
        let ddl = "CREATE TABLE app.node (id bigserial PRIMARY KEY, parent int REFERENCES app.node(id), updated timestamptz);";
        let mut files = [
            ("migrations/001.sql", ddl),
            ("db/schema.sql", ddl),
            ("migrations/002.sql", ddl),
            ("db/tree.sql", "CREATE VIEW tree AS SELECT * FROM app.node;"),
            ("reports/list.sql", "SELECT * FROM node;"),
        ];
        for _ in 0..2 {
            let edges = dependencies(true, &files);
            assert_eq!(edges.len(), 2, "{edges:?}");
            assert!(edges.iter().all(|r| r.to_id.contains(":db/schema.sql:")));
            assert!(edges.iter().any(|r| r.relation_scope == "module"));
            assert!(edges.iter().any(|r| r.relation_scope == "workspace"));
            files.reverse();
        }
        // Equally ranked copies are ambiguous, not a license to pick one.
        files[1].0 = "migrations/003.sql";
        assert!(dependencies(true, &files).is_empty());
    }

    #[test]
    fn recursive_cte_and_non_sql_routines_do_not_reference_tables() {
        let edges = dependencies(
            true,
            &[(
                "body.sql",
                r#"CREATE TABLE items (id int);
WITH RECURSIVE items AS (SELECT 1 AS id UNION ALL SELECT id+1 FROM items WHERE id<3) SELECT * FROM items;
CREATE FUNCTION f() RETURNS int AS $$ SELECT id FROM items; $$ LANGUAGE plpython3u;"#,
            )],
        );
        assert!(edges.is_empty(), "{edges:?}");
    }

    #[test]
    fn comments_do_not_disambiguate_duplicate_table_declarations() {
        let mixed = (
            "mixed.sql",
            r#"CREATE TABLE "app"."Work Queue" (id int);
SELECT * FROM "app"."Work Queue";"#,
        );
        let regional = (
            "regional.sql",
            r#"CREATE TABLE app /* comment */ . "Work Queue" (id int);"#,
        );
        assert_eq!(dependencies(true, &[mixed]).len(), 1);
        assert!(dependencies(true, &[mixed, regional]).is_empty());
        assert!(dependencies(true, &[regional, mixed]).is_empty());
    }

    #[test]
    fn quoted_names_keep_case_around_comments() {
        let edges = dependencies(
            true,
            &[(
                "case.sql",
                r#"CREATE TABLE /* note */ "Accounts" (id int);
CREATE VIEW v AS SELECT * FROM "Accounts";
CREATE VIEW negative AS SELECT * FROM accounts;
CREATE TABLE "Sales" /* schema */ . /* table */ "Orders" (id int);
CREATE VIEW orders_view AS SELECT * FROM "Sales"."Orders";"#,
            )],
        );
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert!(edges
            .iter()
            .any(|e| e.from_id.ends_with(":v") && e.to_id.ends_with(":Accounts")));
        assert!(edges
            .iter()
            .any(|e| e.from_id.ends_with(":orders_view") && e.to_id.ends_with(":Sales.Orders")));
    }

    #[test]
    fn quoted_table_names_preserve_source_whitespace() {
        let edges = dependencies(
            true,
            &[(
                "spaces.sql",
                r#"CREATE TABLE "Work  Queue" (id int);
CREATE VIEW matched AS SELECT * FROM "Work  Queue";
CREATE VIEW wrong AS SELECT * FROM "Work Queue";"#,
            )],
        );
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":matched"));
    }

    #[test]
    fn quoted_dots_are_not_schema_separators() {
        let edges = dependencies(
            true,
            &[(
                "dotted.sql",
                r#"CREATE TABLE "Sales.Orders" (id int);
CREATE VIEW matched AS SELECT * FROM "Sales.Orders";
CREATE VIEW wrong_schema AS SELECT * FROM "Sales"."Orders";
CREATE VIEW wrong_short AS SELECT * FROM "Orders";
CREATE VIEW wrong_case AS SELECT * FROM "Sales.orders";"#,
            )],
        );
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":matched"));
        assert_eq!(edges[0].resolution, "name_only");
    }

    #[test]
    fn backticks_are_case_sensitive_on_both_sides() {
        let edges = dependencies(true, &[("quoted.sql", "CREATE TABLE `Accounts` (id int); CREATE VIEW matched AS SELECT * FROM `Accounts`; CREATE VIEW wrong AS SELECT * FROM accounts;")]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0].from_id.ends_with(":matched"));
    }

    #[test]
    fn truncate_is_a_write_and_quoted_column_does_not_change_table_case() {
        let edges = dependencies(
            true,
            &[(
                "truncate.sql",
                r#"CREATE TABLE Foo ("Foo" int);
CREATE VIEW v AS SELECT * FROM foo;
TRUNCATE TABLE foo;
CREATE FUNCTION clear_t() RETURNS void AS $$ TRUNCATE foo; $$ LANGUAGE SQL;"#,
            )],
        );
        assert_eq!(edges.len(), 3, "{edges:?}");
        assert_eq!(
            edges
                .iter()
                .filter(|r| r.evidence[0].kind == "sql_write")
                .count(),
            2
        );
    }
}
#[cfg(test)]
mod catalog_tests {
    use super::*;

    fn schema() -> Inventory {
        let mut inv = Inventory {
            full: true,
            key: "local/sql".into(),
            ..Default::default()
        };
        for (path, src) in [
            ("db/tables.sql", "CREATE TABLE app.audit (id int); CREATE VIEW app.live AS SELECT id FROM app.audit;"),
            ("migrations/old.sql", "CREATE TABLE app.audit (id int); CREATE TABLE jobs (id int);"),
            ("db/other.sql", "CREATE TABLE archive.audit (id int); CREATE VIEW archive.jobs AS SELECT 1;"),
            ("fixtures/sample.sql", "CREATE TABLE sample (id int); CREATE TABLE audit (id int); CREATE VIEW preview AS SELECT 1;"),
            ("tests/extra.sql", "CREATE TABLE app.audit (id int);"),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "SQL".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv
    }

    #[test]
    fn literal_sites_resolve_in_query_order() {
        let mut inv = schema();
        for _ in 0..2 {
            let catalog = catalog(&inv);
            for (text, expected) in [
                (
                    "SELECT * FROM app.audit AS app -- report",
                    "table:app.audit",
                ),
                ("SELECT * FROM [App].[Audit] AS [App]", "table:app.audit"),
                ("SELECT * FROM app.live", "view:app.live"),
                ("SELECT * FROM live", "view:app.live"),
                ("SELECT * FROM audit", ""),
                ("SELECT * FROM jobs", ""),
                ("SELECT * FROM wrong.live", ""),
                ("SELECT * FROM app.{}", ""),
                ("SELECT * FROM app.live app, app.audit", "view:app.live"),
                ("WITH live AS (SELECT 1) SELECT * FROM live", ""),
                (
                    "WITH RECURSIVE q AS (SELECT * FROM live), live AS (SELECT 1) SELECT * FROM q",
                    "",
                ),
            ] {
                let sql = crate::sql_statement::read(text).unwrap_or_else(|| panic!("{text}"));
                let mut found = Vec::new();
                for site in sql.sites {
                    if let Some(target) = catalog.reads().get(&site.table, "src/read.sql") {
                        let edge = uses(
                            "file:src/read.sql",
                            "src/read.sql",
                            target,
                            site.table.len() > 1,
                        );
                        assert_eq!(edge.kind, "USES_TYPE");
                        assert!(edge.to_id.contains(":db/tables.sql:"), "{edge:?}");
                        assert_eq!(edge.relation_scope, "workspace");
                        assert_eq!(
                            edge.resolution,
                            if site.table.len() > 1 {
                                "exact"
                            } else {
                                "name_only"
                            }
                        );
                        found.push(
                            target
                                .id
                                .rsplit_once("tables.sql:")
                                .expect("target ID")
                                .1
                                .to_owned(),
                        );
                    }
                }
                assert_eq!(found.join(" "), expected, "{text}");
            }
            inv.files.reverse();
        }
    }

    #[test]
    fn test_only_declarations_never_disambiguate_production() {
        let inv = schema();
        let catalog = catalog(&inv);
        for path in [
            "ab_test/service.py",
            "mock_server.go",
            "api-spec/schema.sql",
        ] {
            for name in ["sample", "preview", "audit"] {
                assert!(
                    catalog.reads().get(&[name.into()], path).is_none(),
                    "{path} {name}"
                );
            }
        }
        for path in [
            "tests/q.sql",
            "fixtures/q.sql",
            "__fixtures__/q.sql",
            "db_test.go",
            "db/read_test.SQL",
            "db/read_spec.sql",
            "spec/q.rb",
        ] {
            for name in ["sample", "preview"] {
                assert!(
                    catalog.reads().get(&[name.into()], path).is_some(),
                    "{path} {name}"
                );
            }
            assert!(catalog.reads().get(&["audit".into()], path).is_none());
            assert!(catalog
                .reads()
                .get(&["app".into(), "audit".into()], path)
                .is_some_and(|s| s.file_path == "db/tables.sql"));
        }
        assert!(catalog
            .lookup(&["live".into()], "report.sql", "sql_foreign_key")
            .is_none());
    }
}
