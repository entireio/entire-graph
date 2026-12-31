use super::*;

/// The links among the given files, as `from KIND to`, sorted.
fn links(sources: &[(&str, &str)]) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        key: "local/t".into(),
        ..Default::default()
    };
    for &(path, text) in sources {
        let language = match path.rsplit('.').next().unwrap_or("") {
            "sql" => "SQL",
            "py" => "Python",
            "ts" => "TypeScript",
            "js" => "JavaScript",
            "go" => "Go",
            "java" => "Java",
            "cs" => "C#",
            "rb" => "Ruby",
            "rs" => "Rust",
            "proto" => "Protocol Buffers",
            _ => "Text",
        };
        let mut f = File {
            id: format!("file:{path}"),
            path: path.into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        if language != "Text" {
            f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
        }
        inv.files.push(f);
    }
    let short = |id: &str| {
        id.strip_prefix("local/t:")
            .map_or(id, |rest| rest.splitn(3, ':').last().unwrap_or(rest))
            .to_owned()
    };
    let mut out = Vec::new();
    resolve(&inv, &mut |r| {
        assert_eq!(r.kind == "USES_TYPE", r.reason.contains("table"));
        out.push(format!(
            "{} {} {}",
            short(&r.from_id),
            r.kind,
            short(&r.to_id)
        ));
    });
    out.sort();
    out
}

const SCHEMA: (&str, &str) = (
    "db/schema.sql",
    "CREATE TABLE users (id int, email text);\nCREATE TABLE orders (id int);\nCREATE TABLE app.audit (id int);\nCREATE TABLE a.dup (id int);\nCREATE TABLE b.dup (id int);\nCREATE VIEW active AS SELECT * FROM users;\n",
);

fn tables(path: &str, code: &str) -> Vec<String> {
    links(&[SCHEMA, (path, code)])
        .into_iter()
        .map(|l| l.replace(" USES_TYPE ", " -> "))
        .collect()
}

#[test]
fn python_queries_link_their_function() {
    assert_eq!(
        tables(
            "a.py",
            r#"
import textwrap
def one(cur): cur.execute("SELECT * FROM users WHERE id=%s", (1,))
def multi(cur):
    sql = """
      SELECT o.id FROM orders o
      JOIN users u ON u.id = o.user_id
    """
    cur.execute(sql)
def joined(cur):
    cur.execute("SELECT id " "FROM active " + "WHERE id = 1")
def fstring(cur, cols): cur.execute(f"SELECT {cols} FROM app.audit WHERE id = {1}")
def weak(cur): cur.execute(textwrap.dedent("select id from users"))
class Store:
    QUERY = "INSERT INTO orders (id) VALUES (?)"
    def run(self): return self.db.execute(self.QUERY)
"#,
        ),
        [
            "class:Store -> table:orders",
            "function:fstring -> table:app.audit",
            "function:joined -> view:active",
            "function:multi -> table:orders",
            "function:multi -> table:users",
            "function:one -> table:users",
            "function:weak -> table:users",
        ]
    );
}

#[test]
fn text_that_is_no_query_links_nothing() {
    assert_eq!(
        tables(
            "a.py",
            r#"
def doc():
    """SELECT * FROM users"""
def doc2():
    """Select users from orders"""
    # SELECT * FROM users
def said(log, cur, table):
    log.info("SELECT * FROM users")
    logger.debug("running " + "x")
    print("DELETE FROM users WHERE id = 1")
    raise ValueError("UPDATE users SET id = 1 failed")
def prose(ui):
    ui.show("select a file from users")
    ui.show("Delete from users")
    help = "SELECT * FROM users"
def dynamic(cur, table):
    cur.execute(f"SELECT * FROM {table}")
    cur.execute(f"SELECT * FROM {table}users")
    cur.execute(f"SELECT * FROM users_{table}")
    cur.execute("SELECT * FROM " + table)
    cur.execute("SELECT * FROM users" + table)
    cur.execute("SELECT * FROM %s" % table)
    cur.execute("SELECT * FROM {}".format(table))
    cur.execute(f"SELECT * FROM {table}.users")
def names(cur):
    cur.execute("WITH users AS (SELECT 1) SELECT * FROM users")
    cur.execute("SELECT * FROM missing users")
    cur.execute("SELECT * FROM other.users")
    cur.execute("SELECT * FROM dup")
    cur.execute("SELECT email FROM people WHERE users = 1")
def temporary(cur):
    pass
"#,
        ),
        Vec::<String>::new()
    );
}

#[test]
fn a_file_that_creates_the_table_queries_its_own() {
    assert!(tables(
        "a.py",
        "def f(c):\n    c.execute('CREATE TABLE IF NOT EXISTS users (id int)')\n    c.execute('SELECT * FROM users')\n",
    )
    .is_empty());
}

#[test]
fn script_queries_link_their_function() {
    let code = r#"
export async function raw(db: any) { return db.query("SELECT * FROM users") }
export async function tagged(sql: any) { return sql`SELECT * FROM users WHERE id = ${1}` }
export const arrow = async (db: any) => { await db.query(`
  UPDATE orders SET id = 1`) }
export async function config(db: any) { return db.query({ text: "select id from orders", values: [] }) }
export function hole(sql: any, t: string) { return sql`SELECT * FROM ${t}` }
export function message() { throw new Error("SELECT * FROM users failed") }
export function log(x: any) { console.log("SELECT * FROM users"); x.label = "Select * from users" }
it("SELECT * FROM users works", () => {})
"#;
    assert_eq!(
        tables("a.ts", code),
        [
            "function:arrow -> table:orders",
            "function:config -> table:orders",
            "function:raw -> table:users",
            "function:tagged -> table:users",
        ]
    );
}

#[test]
fn go_queries_and_model_names() {
    let code = r#"package ex
import ("database/sql"; "fmt"; "errors")
const getUser = `-- name: GetUser :one
SELECT id FROM users WHERE id = $1`
type User struct{ ID int }
func (User) TableName() string { return "users" }
type Dynamic struct{}
func (Dynamic) TableName() string { return prefix + "users" }
func Raw(db *sql.DB) { db.Query("SELECT id FROM users") }
func Raw2(db *sql.DB) { db.Exec(`
 INSERT INTO orders (id)
 SELECT id FROM active`) }
func Fail() error { return errors.New("SELECT * FROM users") }
func Printed(t string) { fmt.Printf("SELECT * FROM users"); _ = fmt.Sprintf("SELECT * FROM %s", t) }
"#;
    assert_eq!(
        tables("a.go", code),
        [
            "function:Raw -> table:users",
            "function:Raw2 -> table:orders",
            "function:Raw2 -> view:active",
            "type:User -> table:users",
            "variable:getUser -> table:users",
        ]
    );
}

#[test]
fn java_queries_and_mapped_classes() {
    let code = r#"import javax.persistence.*;
@Entity @Table(name = "users") class UserE { @Id Long id; }
@Entity @Table(name = "audit", schema = "app") class AuditE { }
@Entity @Table(name = "users", schema = "other") class OtherE { }
@Entity @Table(name = NAME) class ComputedE { }
interface Repo {
  @Query(value = "SELECT id FROM users WHERE id = 1", nativeQuery = true) UserE one();
  @Query("SELECT u FROM Users u") UserE jpql();
}
class A {
  void raw(JdbcTemplate j){ j.query("SELECT * FROM " + "orders WHERE id = ?", null); }
  void block(JdbcTemplate j){ j.update("""
    DELETE FROM users
    WHERE id = ?
    """); }
  void log(){ log.info("SELECT * FROM users"); }
  void hql(EntityManager m){ m.createQuery("select o from Orders o where o.id = 1"); }
}
"#;
    assert_eq!(
        tables("A.java", code),
        [
            "class:AuditE -> table:app.audit",
            "class:UserE -> table:users",
            "method:A.block -> table:users",
            "method:A.raw -> table:orders",
            "method:Repo.one -> table:users",
        ]
    );
}

#[test]
fn csharp_ruby_and_rust_queries() {
    assert_eq!(
        tables(
            "A.cs",
            r#"class A {
  void Raw(IDbConnection c) { c.Query<User>("SELECT * FROM [dbo].[nope]"); c.Execute(@"UPDATE users
    SET id = 1"); }
  void Inter(IDbConnection c, int id) { c.Query($"SELECT * FROM orders WHERE id = {id}"); }
  void Hole(IDbConnection c, string t) { c.Query($"SELECT * FROM {t}"); }
  void Error() { throw new InvalidOperationException("SELECT * FROM users"); }
}"#
        ),
        [
            "method:A.Inter -> table:orders",
            "method:A.Raw -> table:users"
        ]
    );
    assert_eq!(
        tables(
            "a.rb",
            "class Usr < ApplicationRecord\n  self.table_name = \"users\"\n  def all\n    connection.execute(<<~SQL)\n      SELECT * FROM orders\n      WHERE id = #{id}\n    SQL\n  end\n  def one; find_by_sql(\"SELECT * FROM active\"); end\n  def bad; find_by_sql(\"SELECT * FROM #{t}\"); end\n  def said; puts \"SELECT * FROM users\"; end\nend\n"
        ),
        [
            "class:Usr -> table:users",
            "method:Usr.all -> table:orders",
            "method:Usr.one -> view:active",
        ]
    );
    assert_eq!(
        tables(
            "a.rs",
            "async fn one(db: &Pool) { sqlx::query!(\"SELECT id FROM users WHERE id = $1\", 1).fetch_one(db).await; }\nfn two(c: &C) { c.execute(r#\"DELETE FROM \"orders\" WHERE id = 1\"#, []); }\nfn log() { println!(\"SELECT * FROM users\"); panic!(\"DELETE FROM users\"); }\nfn hole(t: &str) -> String { format!(\"SELECT * FROM {t}\") }\n"
        ),
        ["function:one -> table:users", "function:two -> table:orders"]
    );
}

#[test]
fn python_mapped_classes() {
    let code = r#"
class User(Base):
    __tablename__ = "users"
class Audit(Base):
    __tablename__ = "audit"
    __table_args__ = (Index("x"), {"schema": "app"})
class Foreign(Base):
    __tablename__ = "users"
    __table_args__ = {"schema": SCHEMA}
class Archived(Base):
    __tablename__ = "users"
    __table_args__ = dict(schema="archive")
class Called(Base):
    __tablename__ = "audit"
    __table_args__ = (Index("x", schema="archive"), dict(schema="app"))
class Shared(Base):
    __tablename__ = "users"
    __table_args__ = COMMON
class Order(models.Model):
    class Meta:
        db_table = "orders"
class Computed(Base):
    __tablename__ = PREFIX + "users"
class Twice(Base):
    if X:
        __tablename__ = "users"
db_table = "users"
"#;
    assert_eq!(
        tables("m.py", code),
        [
            "class:Audit -> table:app.audit",
            "class:Called -> table:app.audit",
            "class:Order -> table:orders",
            "class:User -> table:users",
        ]
    );
}

const PROTO: (&str, &str) = (
    "proto/greet.proto",
    "syntax = \"proto3\";\npackage greet.v1;\noption go_package = \"example.com/app/gen/greetpb;greetpb\";\noption java_package = \"com.example.greet\";\noption csharp_namespace = \"Example.Greet\";\nservice Greeter { rpc SayHello (Req) returns (Res); rpc SayBye (Req) returns (Res); }\nmessage Req {}\nmessage Res {}\n",
);

#[test]
fn go_servers_and_clients() {
    let server = r#"package srv
import (
  "context"
  pb "example.com/app/gen/greetpb"
  other "example.org/greetpb"
)
type server struct{ pb.UnimplementedGreeterServer }
func (s *server) SayHello(ctx context.Context, r *pb.Req) (*pb.Res, error) { return nil, nil }
func (s *server) helper() {}
type alien struct{ other.UnimplementedGreeterServer }
func (s *alien) SayHello() {}
type late struct{}
func (l *late) SayBye() {}
func Reg(g any) { pb.RegisterGreeterServer(g, &late{}) }
type api struct { greeter pb.GreeterClient; name string }
"#;
    let client = r#"package srv
import (
  "context"
  pb "example.com/app/gen/greetpb"
)
func (s *server) SayBye(ctx context.Context, r *pb.Req) (*pb.Res, error) { return nil, nil }
func Local(conn any) { c := pb.NewGreeterClient(conn); c.SayHello(nil, nil); c.Unknown() }
func Param(c pb.GreeterClient) { func() { c.SayBye(nil, nil) }() }
func (a *api) Field() { a.greeter.SayHello(nil, nil) }
func Other(c Local) { c.SayHello(nil, nil) }
func Shadow(c pb.GreeterClient) { go func() { c := fake(); c.SayHello() }() }
"#;
    assert_eq!(
        links(&[PROTO, ("srv/server.go", server), ("srv/client.go", client)]),
        [
            "function:Local CALLS rpc:Greeter.SayHello",
            "function:Param CALLS rpc:Greeter.SayBye",
            "method:api.Field CALLS rpc:Greeter.SayHello",
            "method:late.SayBye OVERRIDES rpc:Greeter.SayBye",
            "method:server.SayBye OVERRIDES rpc:Greeter.SayBye",
            "method:server.SayHello OVERRIDES rpc:Greeter.SayHello",
            "type:late IMPLEMENTS service:Greeter",
            "type:server IMPLEMENTS service:Greeter",
        ]
    );
}

#[test]
fn a_go_server_is_registered_from_another_file() {
    let server = "\u{feff}package main\ntype server struct{}\ntype twice struct{}\nfunc (s *server) SayHello() {}\n";
    let embeds = "package main\nimport pb \"example.com/app/gen/greetpb\"\ntype full struct{ pb.UnimplementedGreeterServer }\nfunc (f *full) SayBye() {}\n";
    let main = "package main\nimport pb \"example.com/app/gen/greetpb\"\nfunc main() { pb.RegisterGreeterServer(g, &server{}); pb.RegisterGreeterServer(g, &full{}); pb.RegisterGreeterServer(g, &twice{}) }\n";
    let other = "package other\ntype server struct{}\nfunc (s *server) SayBye() {}\n";
    assert_eq!(
        links(&[
            PROTO,
            ("cmd/server.go", server),
            ("cmd/embeds.go", embeds),
            ("cmd/main.go", main),
            (
                "cmd/again_windows.go",
                "package main\ntype twice struct{}\n"
            ),
            ("other/server.go", other),
        ]),
        [
            "method:full.SayBye OVERRIDES rpc:Greeter.SayBye",
            "method:server.SayHello OVERRIDES rpc:Greeter.SayHello",
            "type:full IMPLEMENTS service:Greeter",
            "type:server IMPLEMENTS service:Greeter",
        ]
    );
}

#[test]
fn python_servers_and_clients() {
    let code = r#"
import greet_pb2_grpc
from gen import greet_pb2_grpc as rpc
from health import health_pb2_grpc
class Greeter(greet_pb2_grpc.GreeterServicer):
    def SayHello(self, request, context): return None
    def other(self): pass
class Alien(health_pb2_grpc.GreeterServicer):
    def SayHello(self, request, context): return None
class Client:
    def __init__(self, ch): self.stub = rpc.GreeterStub(ch)
    def hello(self): return self.stub.SayHello(1)
def call(ch):
    stub = greet_pb2_grpc.GreeterStub(ch)
    return stub.SayBye(1)
def unknown(stub): return stub.SayBye(1)
"#;
    assert_eq!(
        links(&[PROTO, ("a.py", code)]),
        [
            "class:Greeter IMPLEMENTS service:Greeter",
            "function:call CALLS rpc:Greeter.SayBye",
            "method:Client.hello CALLS rpc:Greeter.SayHello",
            "method:Greeter.SayHello OVERRIDES rpc:Greeter.SayHello",
        ]
    );
}

#[test]
fn java_and_csharp_servers_and_clients() {
    let java = r#"package app;
import com.example.greet.GreeterGrpc;
class GreeterImpl extends GreeterGrpc.GreeterImplBase {
  @Override public void sayHello(Req r, StreamObserver<Res> o){}
  void other(){}
}
class Client {
  private final GreeterGrpc.GreeterBlockingStub stub;
  void field(){ stub.withDeadlineAfter(1, S).sayHello(null); this.stub.sayBye(null); }
  void local(Channel ch){ var s = GreeterGrpc.newBlockingStub(ch); s.sayBye(null); }
  void none(Other stub2){ stub2.sayBye(null); }
}
"#;
    let alien = "package app;\nimport org.alien.GreeterGrpc;\nclass X extends GreeterGrpc.GreeterImplBase { public void sayHello(){} }\n";
    let csharp = r#"using Example.Greet;
class GreeterService : Greeter.GreeterBase {
  public override Task<Res> SayHello(Req r, ServerCallContext c) => null;
}
class Client(Greeter.GreeterClient client) {
  Task Run() => client.SayHelloAsync(new Req());
  void Local(Channel ch) { var c = new Greeter.GreeterClient(ch); c.SayBye(null); }
}
"#;
    assert_eq!(
        links(&[PROTO, ("A.java", java), ("X.java", alien), ("a.cs", csharp)]),
        [
            "class:GreeterImpl IMPLEMENTS service:Greeter",
            "class:GreeterService IMPLEMENTS service:Greeter",
            "method:Client.Local CALLS rpc:Greeter.SayBye",
            "method:Client.Run CALLS rpc:Greeter.SayHello",
            "method:Client.field CALLS rpc:Greeter.SayBye",
            "method:Client.field CALLS rpc:Greeter.SayHello",
            "method:Client.local CALLS rpc:Greeter.SayBye",
            "method:GreeterImpl.sayHello OVERRIDES rpc:Greeter.SayHello",
            "method:GreeterService.SayHello OVERRIDES rpc:Greeter.SayHello",
        ]
    );
}

#[test]
fn script_servers_and_clients() {
    let server = r#"
const grpc = require('@grpc/grpc-js');
const proto = grpc.loadPackageDefinition(loader.loadSync(PATH)).greet.v1;
function sayHello(call, cb) { cb(null, {}) }
function bye(call, cb) { cb(null, {}) }
function main() {
  const server = new grpc.Server();
  server.addService(proto.Greeter.service, { sayHello, SayBye: bye });
}
function client() {
  const c = new proto.Greeter('x', grpc.credentials.createInsecure());
  c.sayHello({}, () => {});
}
"#;
    let typed = r#"
import { GreeterClient } from './gen/greet_grpc_pb';
import { GreeterClient as Mine } from './greeter-client';
export class Api {
  constructor(private client: GreeterClient, private mine: Mine) {}
  hello() { return this.client.sayHello({}); }
  own() { return this.mine.sayHello({}); }
}
"#;
    assert_eq!(
        links(&[PROTO, ("s.js", server), ("t.ts", typed)]),
        [
            "function:bye OVERRIDES rpc:Greeter.SayBye",
            "function:client CALLS rpc:Greeter.SayHello",
            "function:sayHello OVERRIDES rpc:Greeter.SayHello",
            "method:Api.hello CALLS rpc:Greeter.SayHello",
        ]
    );
}

#[test]
fn a_service_declared_twice_needs_its_import() {
    let second = (
        "proto/v2/greet.proto",
        "package greet.v2;\noption go_package = \"example.com/app/gen/v2/greetpb\";\nservice Greeter { rpc SayHello (Req) returns (Res); }\n",
    );
    let go = "package a\nimport pb \"example.com/app/gen/v2/greetpb\"\nfunc F(c pb.GreeterClient) { c.SayHello(nil) }\n";
    let python =
        "from x import greet_pb2_grpc\ndef f(ch): greet_pb2_grpc.GreeterStub(ch).SayHello(1)\n";
    assert_eq!(
        links(&[PROTO, second, ("a.go", go), ("a.py", python)]),
        ["function:F CALLS rpc:Greeter.SayHello"]
    );
}

#[test]
fn copies_of_a_service_resolve_inside_the_project() {
    let copy = "package shop;\nservice Cart { rpc Add (Req) returns (Res); }\n";
    let code = "import cart_pb2_grpc\ndef f(ch): cart_pb2_grpc.CartStub(ch).Add(1)\n";
    let found = |path: &str| {
        links(&[
            ("protos/cart.proto", copy),
            ("src/a/proto/cart.proto", copy),
            ("src/a/requirements.txt", ""),
            ("src/b/requirements.txt", ""),
            (path, code),
        ])
    };
    assert_eq!(found("src/a/main.py"), ["function:f CALLS rpc:Cart.Add"]);
    assert!(found("src/b/main.py").is_empty());
    assert!(found("main.py").is_empty());
}

#[test]
fn handwritten_clients_are_not_grpc() {
    let own = "package client\ntype GreeterClient struct{}\nfunc NewGreeterClient() *GreeterClient { return nil }\n";
    let used = "package app\nimport \"example.com/app/client\"\nfunc F() { c := client.NewGreeterClient(); c.SayHello(nil) }\n";
    let proto = (
        "g.proto",
        "package g;\nservice Greeter { rpc SayHello (Req) returns (Res); }\n",
    );
    assert!(links(&[
        proto,
        ("go.mod", "module example.com/app\n"),
        ("client/c.go", own),
        ("app/a.go", used)
    ])
    .is_empty());
}

#[test]
fn kafka_topics_share_a_channel() {
    let java = r#"import org.springframework.kafka.annotation.KafkaListener;
class A { KafkaTemplate<String,String> kafkaTemplate; Mail mail;
 void prod(){ kafkaTemplate.send("orders.created", "x"); mail.send("orders.created"); }
 @KafkaListener(topics = {"orders.created", "${topic}"}) void cons(String m){}
}
"#;
    let python = r#"from confluent_kafka import Producer
def prod(producer): producer.produce("orders.created", b"x")
def cons(consumer): consumer.subscribe(["orders.created"])
def dyn(producer, t): producer.produce(t)
"#;
    let ts = r#"import { Kafka } from 'kafkajs';
export async function prod(producer: any) { await producer.send({ topic: "orders.created", messages: [] }) }
export async function cons(consumer: any) { await consumer.subscribe({ topic: "orders.created" }) }
"#;
    let plain = "def prod(producer): producer.send('orders.created')\n";
    assert_eq!(
        links(&[
            ("A.java", java),
            ("a.py", python),
            ("a.ts", ts),
            ("b.py", plain)
        ]),
        [
            "function:cons LISTENS_ON external:channel:orders.created",
            "function:cons LISTENS_ON external:channel:orders.created",
            "function:prod EMITS external:channel:orders.created",
            "function:prod EMITS external:channel:orders.created",
            "method:A.cons LISTENS_ON external:channel:orders.created",
            "method:A.prod EMITS external:channel:orders.created",
        ]
    );
}

#[test]
fn hostile_code_stays_linear() {
    let started = std::time::Instant::now();
    let schema: String = (0..5000)
        .map(|i| format!("CREATE TABLE t{i} (id int);\n"))
        .collect();
    let chain = vec!["\"SELECT * FROM t1 \""; 20_000].join(" + ");
    let unions: String = (0..5000)
        .map(|i| format!("SELECT id FROM t{i} WHERE id = 1 UNION "))
        .collect();
    let sum = vec!["1"; 20_000].join(" + ");
    let code = format!(
        "N = {sum}\ndef a(c):\n    c.execute({chain})\ndef b(c):\n    c.execute(\"{unions}SELECT 1\")\ndef d(c):\n    c.execute(\"SELECT {}\")\n",
        "(".repeat(200_000)
    );
    let found = links(&[("s.sql", &schema), ("a.py", &code)]);
    assert_eq!(found.len(), 5000);
    assert!(started.elapsed().as_secs() < 20);
}

#[test]
fn tables_of_tests_serve_only_tests() {
    let real = ("migrations/001_init.up.sql", "CREATE TABLE flow (id int);");
    let copy = (
        "tests/fixtures/base.sql",
        "CREATE TABLE flow (id int);\nCREATE TABLE extra (id int);",
    );
    let code = "def load(c): c.execute('SELECT id FROM flow WHERE id = 1')\ndef more(c): c.execute('SELECT id FROM extra WHERE id = 1')\n";
    let mut inv = Inventory {
        full: true,
        key: "local/t".into(),
        ..Default::default()
    };
    for (path, text, language) in [
        (real.0, real.1, "SQL"),
        (copy.0, copy.1, "SQL"),
        ("app.py", code, "Python"),
        ("tests/test_app.py", code, "Python"),
    ] {
        let mut f = File {
            id: format!("file:{path}"),
            path: path.into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
        inv.files.push(f);
    }
    let mut out = Vec::new();
    resolve(&inv, &mut |r| {
        out.push(format!("{} {}", r.from_id, r.to_id))
    });
    out.sort();
    assert_eq!(
        out,
        [
            "local/t:Python:app.py:function:load local/t:SQL:migrations/001_init.up.sql:table:flow",
            "local/t:Python:tests/test_app.py:function:load local/t:SQL:migrations/001_init.up.sql:table:flow",
            "local/t:Python:tests/test_app.py:function:more local/t:SQL:tests/fixtures/base.sql:table:extra",
        ]
    );
}

#[test]
fn jpql_in_a_variable_names_entities() {
    let code = r#"import jakarta.persistence.*;
import org.springframework.data.cassandra.core.mapping.Table;
@Table(name = "users") class CassandraRow {}
class Repo {
  void passed() { String q = "SELECT u FROM users u WHERE u.id = 1"; em.createQuery(q); }
  void named() { String jpql = "SELECT u FROM users u WHERE u.id = 1"; run(jpql); }
  void parts() { String sql = "SELECT u FROM users u"; sql += " WHERE u.id = 1"; em.createQuery(sql, User.class); }
  void real() { String s = "SELECT id FROM orders WHERE id = 1"; em.createNativeQuery(s); }
}
"#;
    assert_eq!(
        tables("Repo.java", code),
        ["method:Repo.real -> table:orders"]
    );
}

#[test]
fn menu_texts_and_expected_texts_are_no_queries() {
    let code = r#"
def menu(x):
    x.select("Select email from users")
    x.update("Delete from users")
def check():
    assert build() == "SELECT * FROM users"
    if q == "SELECT * FROM users": pass
def real(x):
    x.update("delete from orders")
    x.select("SELECT id FROM users")
    assert x.execute("SELECT * FROM active")
"#;
    assert_eq!(
        tables("a.py", code),
        [
            "function:real -> table:orders",
            "function:real -> table:users",
            "function:real -> view:active",
        ]
    );
}

const USER: (&str, &str) = (
    "proto/user.proto",
    "syntax = \"proto3\";\npackage acme;\nservice User { rpc GetUser (Req) returns (Res); rpc Save (Req) returns (Res); rpc Close (Req) returns (Res); }\nmessage Req {}\nmessage Res {}\n",
);

#[test]
fn script_classes_written_by_hand_are_not_generated() {
    let own = "export class UserClient { getUser(id: string) { return fetch('/u'); } }\n";
    let used = "import { UserClient } from './user-client';\nexport function a() { const c = new UserClient(); return c.getUser('1'); }\n";
    let index = "import { UserClient } from './user';\nexport function b(c: UserClient) { return c.getUser('1'); }\n";
    let real = "import { UserClient } from './gen/user_grpc_pb';\nexport function d(c: UserClient) { return c.getUser(q); }\n";
    let generated = "// package: acme\nexport class UserClient { getUser(q: Req) {} }\n";
    let dynamic = "const pkg = grpc.loadPackageDefinition(def);\nclass User { getUser() {} }\nfunction e() { new User().getUser(); }\n";
    let service = "class UserService { getUser() {} }\nfunction save() {}\nserver.addService(UserService, { save });\n";
    assert_eq!(
        links(&[
            USER,
            ("web/user-client.ts", own),
            ("web/use.ts", used),
            ("web/user/index.ts", own),
            ("web/index.ts", index),
            ("web/gen/user_grpc_pb.d.ts", generated),
            ("web/real.ts", real),
            ("web/service.js", service),
            ("web/dynamic.js", dynamic),
        ]),
        ["function:d CALLS rpc:User.GetUser"]
    );
}

#[test]
fn handlers_are_functions_the_file_gives() {
    let other = r#"
const h = require('./h');
const { save } = require('./save');
class Repo { getUser(id) { return 1; } save(x) {} close() {} }
const server = new grpc.Server();
server.addService(proto.User.service, { getUser: h.getUser, save, close: (c, cb) => cb(null, {}) });
"#;
    assert_eq!(links(&[USER, ("s.js", other)]), Vec::<String>::new());
    let own = r#"
class Repo { getUser(id) { return 1; } }
function getUser(call, cb) {}
const store = (call, cb) => {};
server.addService(proto.User.service, { getUser, save: store, close(call, cb) {} });
"#;
    assert_eq!(
        links(&[USER, ("s.js", own)]),
        [
            "function:getUser OVERRIDES rpc:User.GetUser",
            "function:store OVERRIDES rpc:User.Save",
            "method:close OVERRIDES rpc:User.Close",
        ]
    );
}

#[test]
fn a_package_is_read_once_for_its_client_fields() {
    let started = std::time::Instant::now();
    let head =
        "package h\nimport pb \"example.com/app/gen/greetpb\"\n// Greeter and GreeterClient.\n";
    let body: String = (0..40)
        .map(|j| format!("func x{j}(a int) int {{ if a > {j} {{ return a }}; return {j} }}\n"))
        .collect();
    let files: Vec<(String, String)> = (0..300)
        .map(|i| {
            let code = format!("{head}type S{i} struct {{ c pb.GreeterClient }}\nfunc (s *S{i}) A() {{ s.c.SayHello(nil) }}\n{body}");
            (format!("h/f{i}.go"), code.replace("func x", &format!("func x{i}_")))
        })
        .collect();
    let mut sources = vec![PROTO];
    sources.extend(files.iter().map(|(p, c)| (p.as_str(), c.as_str())));
    assert_eq!(links(&sources).len(), 300);
    // Each file reading every other one took minutes.
    assert!(started.elapsed().as_secs() < 60);
}

#[test]
fn only_a_kafka_client_names_a_topic() {
    let java = r#"import org.apache.kafka.clients.producer.ProducerRecord;
class A { KafkaTemplate<String,String> kafkaTemplate;
 void mail(){ kafkaMailer.send("bob"); }
 void check(){ assertThat(v).isEqualTo(new ProducerRecord<>("expected", "x")); verify(p).send(eq(new ProducerRecord<>("expected", "x"))); }
 void sent(){ producer.send(new ProducerRecord<>("orders", "x")); }
 void later(){ ProducerRecord<String, String> r = new ProducerRecord<>("late", "x"); producer.send(r); }
}
"#;
    let ts = r#"import { Kafka } from '@confluentinc/kafka-javascript';
const orderProducer = kafka.producer();
export async function sent() { await orderProducer.send({ topic: "orders", messages: [] }) }
export async function mail() { await emailProducer.send({ topic: "welcome" }) }
"#;
    assert_eq!(
        links(&[("A.java", java), ("a.ts", ts)]),
        [
            "function:sent EMITS external:channel:orders",
            "method:A.later EMITS external:channel:late",
            "method:A.sent EMITS external:channel:orders",
        ]
    );
}

#[test]
fn a_topic_is_the_argument_the_client_reads_as_one() {
    let java = r#"import org.springframework.kafka.core.KafkaTemplate;
class A { KafkaTemplate<String, Map<String, String>> template; KafkaTemplate<String, String> kafkaTemplate; RabbitTemplate rabbitKafkaTemplate;
 void def(){ kafkaTemplate.sendDefault("hello"); kafkaTemplate.sendDefault("key", "hello"); }
 void one(){ kafkaTemplate.send("payload"); kafkaTemplate.sendAndReceive("payload", "x"); }
 void rabbit(){ rabbitKafkaTemplate.send("exchange", "key"); }
 void producer(KafkaProducer<String, String> kafkaProducer){ kafkaProducer.send("none", cb); }
 void sent(){ template.send("orders", "x"); }
 void asked(){ replying.sendAndReceive(new ProducerRecord<>("requests", "x")); }
}
"#;
    let python = r#"from kafka import KafkaProducer
from mail import EmailProducer
orders_producer = KafkaProducer()
class Mail:
    def __init__(self): self.producer = EmailProducer()
def mail(emailProducer): emailProducer.send("bob")
def sent(): orders_producer.send("orders", b"x")
"#;
    let same = "from kafka import KafkaProducer\nclass M:\n    def __init__(self): self.producer = EmailProducer()\n    def go(self): self.producer.send('bob')\n";
    let script = r#"import { Kafka } from 'kafkajs';
const producer = new EmailProducer();
export function mail() { producer.send({ topic: "welcome" }) }
"#;
    let made = "import { Kafka } from 'kafkajs';\nconst producer = new Kafka(c).producer();\nexport function sent() { producer.send({ topic: 'orders' }) }\nconst p = kafka.producer();\nexport function short() { p.send({ topic: 'orders', messages: [] }) }\nlet c: Consumer = kafka.consumer({ groupId: 'g' });\nexport function got() { c.subscribe({ topics: ['orders'] }) }\nexport function wrong() { p.subscribe({ topic: 'no' }); q.send({ topic: 'no' }) }\nconst m = new Mailer(); m = kafka.producer();\nexport function mixed() { m.send({ topic: 'no' }) }\n";
    assert_eq!(
        links(&[
            ("A.java", java),
            ("a.py", python),
            ("b.py", same),
            ("a.js", script),
            ("b.js", made)
        ]),
        [
            "function:got LISTENS_ON external:channel:orders",
            "function:sent EMITS external:channel:orders",
            "function:sent EMITS external:channel:orders",
            "function:short EMITS external:channel:orders",
            "method:A.asked EMITS external:channel:requests",
            "method:A.sent EMITS external:channel:orders",
        ]
    );
}

#[test]
fn a_name_of_another_type_hides_a_client() {
    let java = r#"package app;
import com.example.greet.GreeterGrpc;
class C {
  private GreeterGrpc.GreeterBlockingStub stub;
  void param(Other stub) { stub.sayHello(null); this.stub.sayBye(null); }
  void local() { Other stub = other(); stub.sayHello(null); }
  void var1() { var stub = other(); stub.sayHello(null); }
  void loop(List<Other> l) { for (Other stub : l) { stub.sayHello(null); } }
  void lambda(List<Other> l) { l.forEach(stub -> stub.sayHello(null)); l.forEach((stub, i) -> stub.sayHello(null)); }
  void res() { try (Other stub = open()) { stub.sayHello(null); } catch (Other stub) { stub.sayHello(null); } }
  void is(Object o) { if (o instanceof Other stub) { stub.sayHello(null); } }
  void field() { stub.sayHello(null); }
}
class D { Other stub; void none() { stub.sayHello(null); this.stub.sayHello(null); } }
record R(Other stub) { void none() { stub.sayHello(null); } }
"#;
    let csharp = r#"using Example.Greet;
class C {
  private readonly Greeter.GreeterClient client;
  void Param(Other client) { client.SayHello(null); this.client.SayBye(null); }
  void Local() { var client = Make(); client.SayHello(null); }
  void Typed() { Other client = Make(); client.SayHello(null); }
  void Loop(List<Other> l) { foreach (var client in l) { client.SayHello(null); } }
  void Lambda(List<Other> l) { l.ForEach(client => client.SayHello(null)); l.Each((client, i) => client.SayHello(null)); }
  void Out() { Try(out var client); client.SayHello(null); }
  void Is(object o) { if (o is Other client) client.SayHello(null); }
  void Pair() { var (client, b) = Make(); client.SayHello(null); }
  void Shape(object o) { if (o is Other { X: 1 } client) client.SayHello(null); }
  void Field() { client.SayHello(null); }
}
class D { Other client; void None() { client.SayHello(null); } }
"#;
    let go = r#"package app
import pb "example.com/app/gen/greetpb"
var client = pb.NewGreeterClient(conn)
type App struct { greeter pb.GreeterClient }
func Param(client Other) { client.SayHello(nil) }
func Two() { client, err := other(); client.SayHello(nil) }
func Loop(l []Other) { for _, client := range l { client.SayHello(nil) } }
func Typed() { var client Other; client.SayHello(nil) }
func Lit() { f(func(client Other) { client.SayHello(nil) }) }
func (a *App) Hidden(l []Other) { for _, a := range l { a.greeter.SayHello(nil) } }
func (client *App) Recv() { client.SayHello(nil) }
func Used(cb func(client Other)) { client.SayHello(nil) }
func (a *App) Field() { a.greeter.SayBye(nil) }
"#;
    let python = r#"
import greet_pb2_grpc
stub = greet_pb2_grpc.GreeterStub(ch)
def param(stub): stub.SayHello(1)
def default(stub=None): stub.SayHello(1)
def typed(stub: Other, *rest): stub.SayHello(1)
def loop(l):
    for stub in l: stub.SayHello(1)
def two():
    stub, x = other()
    stub.SayHello(1)
def ctx():
    with other() as stub: stub.SayHello(1)
def lam(l): return map(lambda stub: stub.SayHello(1), l)
def imported():
    from other import stub
    stub.SayHello(1)
def matched(x):
    match x:
        case Foo(stub=stub): stub.SayHello(1)
def comp(l): return [stub.SayHello(1) for stub in l]
class C:
    client = greet_pb2_grpc.GreeterStub(ch)
    def bare(self): client.SayHello(1)
    def own(self): self.client.SayBye(1)
def used(): stub.SayHello(1)
"#;
    let ts = r#"
import { GreeterClient } from './gen/greet_grpc_pb';
const client = new GreeterClient('x');
export function param(client: Other) { client.sayHello({}); }
export function destructured({ client }: Deps) { client.sayHello({}); }
export function local() { const { client } = deps(); client.sayHello({}); }
export function arrow(l: Other[]) { l.forEach(client => client.sayHello({})); l.forEach((client) => client.sayHello({})); }
export function loop(l: Other[]) { for (const client of l) { client.sayHello({}); } }
export function caught() { try { x(); } catch (client) { client.sayHello({}); } }
export function opened() { let client; client = make(); client.sayHello({}); }
export function given() { let c; c = new GreeterClient('x'); c.sayBye({}); }
export function named() { class client {} client.sayHello({}); }
export function used(cb: (client: Other) => void) { client.sayHello({}); }
export function late() { let c: GreeterClient; c = make(); c.sayBye({}); }
class A { other = new GreeterClient('x'); bare() { other.sayHello({}); } own() { this.other.sayBye({}); } }
"#;
    assert_eq!(
        links(&[
            PROTO,
            ("A.java", java),
            ("a.cs", csharp),
            ("a.go", go),
            ("a.py", python),
            ("a.ts", ts)
        ]),
        [
            "function:Used CALLS rpc:Greeter.SayHello",
            "function:given CALLS rpc:Greeter.SayBye",
            "function:late CALLS rpc:Greeter.SayBye",
            "function:used CALLS rpc:Greeter.SayHello",
            "function:used CALLS rpc:Greeter.SayHello",
            "method:A.own CALLS rpc:Greeter.SayBye",
            "method:App.Field CALLS rpc:Greeter.SayBye",
            "method:C.Field CALLS rpc:Greeter.SayHello",
            "method:C.Param CALLS rpc:Greeter.SayBye",
            "method:C.field CALLS rpc:Greeter.SayHello",
            "method:C.own CALLS rpc:Greeter.SayBye",
            "method:C.param CALLS rpc:Greeter.SayBye",
        ]
    );
}

#[test]
fn a_go_client_field_serves_every_file_of_its_package() {
    let api = "// Package app.\npackage app\nimport pb \"example.com/app/gen/greetpb\"\ntype App struct { greeter pb.GreeterClient }\n";
    let handler = "package app\nfunc (a *App) Hello() { a.greeter.SayHello(nil) }\nfunc (o *Other) Hello() { o.greeter.SayHello(nil) }\n";
    // Another package of the same directory has a type of the same name.
    let test = "package app_test\ntype App struct { greeter Fake }\nfunc (a *App) Try() { a.greeter.SayHello(nil) }\n";
    assert_eq!(
        links(&[
            PROTO,
            ("app/api.go", api),
            ("app/handler.go", handler),
            ("app/handler_test.go", test),
            ("other/handler.go", handler)
        ]),
        ["method:App.Hello CALLS rpc:Greeter.SayHello"]
    );
}
