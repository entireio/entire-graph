use super::*;

/// The routes of a file, as `path name`, sorted.
fn routes(code: &str) -> Vec<String> {
    let mut f = File {
        path: "app.py".into(),
        language: "Python".into(),
        content: code.as_bytes().to_vec(),
        ..Default::default()
    };
    f.symbols = crate::symbols::records("local/t", &f, crate::parse(&f).entities);
    let mut out = Vec::new();
    tornado(&f, &mut out);
    let mut out: Vec<_> = out
        .iter()
        .map(|r| {
            let name = r.from_id.rsplit(':').next().unwrap_or("");
            format!("{} {name}", &r.to_id["external:route:".len()..])
        })
        .collect();
    out.sort();
    out
}

#[test]
fn routing_calls_of_each_framework_name_their_handler() {
    let handlers = "def a(r): pass\ndef b(r): pass\ndef c(r): pass\nclass H(tornado.web.RequestHandler): pass\nclass E(HTTPEndpoint): pass\n";
    for (code, want) in [
        (
            "r = [Route('/', a), Route(\n  '/b', b, methods=['GET']), WebSocketRoute('/ws', c), Mount('/m', E)]\n",
            &["/ a", "/b b", "/m E", "/ws c"][..],
        ),
        (
            "app.add_route('/a', a)\napp.mount('/s', E)\napp.add_websocket_route('/w', c)\n",
            &["/a a", "/s E", "/w c"],
        ),
        (
            "app.router.add_get('/a', a)\napp.router.add_post('/b', b)\napp.add_routes([web.get('/c', c), web.view('/e', E)])\n",
            &["/a a", "/b b", "/c c", "/e E"],
        ),
        ("app.add_url_rule('/a', a)\n", &["/a a"]),
        (
            "h = [(r'api', H), (r'/x/([0-9]+)', H), (r'^/y$', H), url(r'/z', H), Rule('/r', H)]\n",
            &["/api H", "/r H", "/x/{param} H", "/y H", "/z H"],
        ),
        ("urlpatterns = [url(r'^users/$', a)]\n", &["/users a"]),
        (
            "import tornado.web\nclass F(Base): pass\nh = [tornado.web.url(r'.*', F)]\n",
            &["/.* F"],
        ),
        ("class F(Base): pass\nh = [url('.*', F)]\n", &[]),
        (
            "from tornado.web import (\n  Application,\n  url as endpoint,\n)\nfrom aiohttp import web as w\nh = [endpoint(r'/z', H), w.get('/c', c)]\n",
            &["/c c", "/z H"],
        ),
    ] {
        assert_eq!(routes(&format!("{handlers}{code}")), want, "{code}");
    }
}

#[test]
fn other_calls_and_pairs_are_no_routes() {
    let code = "def f(e): pass
class Row: pass
bus.subscribe('created', f)
bus.subscribe('/created', f)
client.get('/x', f)
run('desc', f)
pairs = [('created', f), ('row', Row), ('.*', f)]
table = make()('/x', f)
";
    assert_eq!(routes(code), Vec::<String>::new());
}

/// The route edges of several files, as `path name`, sorted.
fn handled(files: &[(&str, &str, &str)]) -> Vec<String> {
    let mut inv = Inventory {
        key: "local/t".into(),
        ..Default::default()
    };
    for &(path, language, code) in files {
        let mut f = File {
            path: path.into(),
            language: language.into(),
            content: code.as_bytes().to_vec(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
        inv.files.push(f);
    }
    let mut rows = Vec::new();
    let reg = resolve(&inv, &mut |r| rows.push(r));
    crate::edges::resolve_masked(&inv, &mut |r| rows.push(r), &reg.masks, &reg.handled);
    let mut out: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "HANDLES_ROUTE")
        .map(|r| {
            let name = r.from_id.rsplit(':').next().unwrap_or("");
            format!("{} {name}", &r.to_id["external:route:".len()..])
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_rejected_call_hides_only_its_own_path() {
    let probe = "def callback(r): pass
def users(r): pass
def probe(client, bus):
    client.get('/health', callback)
    bus.subscribe('users', users)
";
    let flask = "@app.route('/health')\ndef health():\n    return 'ok'\n\n\n@app.route('/users')\ndef people(): return []\n";
    let express = "function setup(app) {\n  app.get('/health', (req, res) => res.send('ok'));\n}\n";
    let own = "@app.route('/callback')\ndef hook():\n    return 1\n\n\ndef test(client): client.get('/callback', hook)\n";
    assert_eq!(
        handled(&[("probe.py", "Python", probe)]),
        Vec::<String>::new()
    );
    assert_eq!(
        handled(&[
            ("probe.py", "Python", probe),
            ("app.py", "Python", flask),
            ("own.py", "Python", own),
            ("web/app.js", "JavaScript", express),
        ]),
        [
            "/callback hook",
            "/health health",
            "/health setup",
            "/users people"
        ]
    );
}

#[test]
fn a_test_that_repeats_a_path_given_as_data_handles_no_route() {
    let first = "def key(): pass\ndef test_read(client): client.read('/salt', key)\n";
    let second = "@app.route('/salt')\ndef serve():\n    def inner(): pass\n    return inner\n\n\ndef test_put(client):\n    client.put('/salt', '1')\n\n\ndef test_other(client):\n    client.put('/other', '1')\n";
    assert_eq!(
        handled(&[
            ("tests/test_a.py", "Python", first),
            ("tests/test_b.py", "Python", second),
        ]),
        // `/other` is the literal scan's own guess.
        ["/other test_other", "/salt serve"]
    );
}
