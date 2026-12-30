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
    tornado(&f, &mut out, &mut HashSet::new());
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
