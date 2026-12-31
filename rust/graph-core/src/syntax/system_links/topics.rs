//! Kafka topics named by a literal: the producer EMITS and the consumer
//! LISTENS_ON the channel endpoint of the topic, the one other pub/sub calls
//! share. Only calls and annotations of a Kafka client the file imports
//! count, since `send` and `subscribe` mean anything elsewhere.
use super::*;
use crate::edges::pattern_re as re;
use std::collections::HashSet;

pub(super) fn mentions(f: &File) -> bool {
    let any = |needles: &[&[u8]]| needles.iter().any(|n| contains(&f.content, n));
    match f.language.as_str() {
        "Java" => any(&[b"springframework.kafka", b"org.apache.kafka"]),
        "Python" => any(&[
            b"import aiokafka",
            b"from aiokafka",
            b"import kafka",
            b"from kafka",
            b"confluent_kafka",
        ]),
        "JavaScript" | "TypeScript" => any(&[
            b"kafkajs",
            b"confluent-kafka-javascript",
            b"@confluentinc/kafka-javascript",
        ]),
        _ => false,
    }
}

pub(super) fn resolve(f: &File, root: Node, owners: &Owners, emit: &mut dyn FnMut(Relation)) {
    let src = f.content.as_slice();
    let lines = line_starts(src);
    let clients = Clients::new(f);
    let mut seen = HashSet::new();
    let mut add = |kind: &str, topic: &str, at: usize| {
        let from = owners.id(at);
        if !seen.insert((kind.to_owned(), topic.to_owned(), from.to_owned())) {
            return;
        }
        let line = line_at(&lines, at);
        emit(Relation {
            from_id: from.into(),
            to_id: format!("external:channel:{topic}"),
            kind: kind.into(),
            confidence: 0.7,
            reason: "Kafka client call or listener names the topic".into(),
            relation_scope: "external".into(),
            resolution: "pattern".into(),
            target_kind: "channel".into(),
            evidence: vec![Evidence::new("kafka_topic", &f.path, line, line, topic)],
            ..Default::default()
        });
    };
    walk(root, &mut |n| match f.language.as_str() {
        "Java" => java(n, src, &clients, &mut add),
        "Python" => python(n, src, &clients, &mut add),
        _ => script(n, src, &clients, &mut add),
    });
}

/// A topic name Kafka accepts. A regular expression or `${...}` is none.
fn topic(n: Node, src: &[u8]) -> Option<&str> {
    literal(n, src).filter(|t| {
        t.len() <= 249
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}

type Add<'a> = dyn FnMut(&str, &str, usize) + 'a;

fn each(n: Node, src: &[u8], kind: &str, add: &mut Add) {
    let list = matches!(
        n.ty(),
        b"list" | b"array" | b"array_initializer" | b"element_value_array_initializer"
    );
    for item in if list { n.children() } else { vec![n] } {
        if let Some(name) = topic(item, src) {
            add(kind, name, item.start());
        }
    }
}

fn java(n: Node, src: &[u8], clients: &Clients, add: &mut Add) {
    match n.ty() {
        b"annotation"
            if n.field(b"name")
                .is_some_and(|m| m.text(src) == b"KafkaListener") =>
        {
            for pair in n
                .field(b"arguments")
                .into_iter()
                .flat_map(|a| a.children())
                .filter(|p| p.field(b"key").is_some_and(|k| k.text(src) == b"topics"))
            {
                if let Some(value) = pair.field(b"value") {
                    each(value, src, "LISTENS_ON", add);
                }
            }
        }
        // A record is sent where a send call takes it, or later when a
        // variable or a return value holds it. Any other is compared with.
        b"variable_declarator" | b"assignment_expression" => {
            let value = n.field(b"value").or_else(|| n.field(b"right"));
            if let Some(name) = value.and_then(|v| record(v, src)) {
                each(name, src, "EMITS", add);
            }
        }
        b"return_statement" => {
            for name in n.children().into_iter().filter_map(|v| record(v, src)) {
                each(name, src, "EMITS", add);
            }
        }
        b"method_invocation" => {
            let method = n.field(b"name").map_or("", |m| m.text_str(src));
            // Only send(topic, value...) takes a topic. sendAndReceive takes a
            // record or a message, sendDefault a key and a value.
            if !matches!(method, "send" | "sendAndReceive") {
                return;
            }
            let arguments = n
                .field(b"arguments")
                .map(|a| a.children())
                .unwrap_or_default();
            let Some(&first) = arguments.first() else {
                return;
            };
            let object = n.field(b"object").map_or("", |o| o.text_str(src));
            let template = method == "send" && arguments.len() > 1 && clients.template(object);
            if let Some(name) = record(first, src).or(template.then_some(first)) {
                each(name, src, "EMITS", add);
            }
        }
        _ => {}
    }
}

/// The topic argument of `new ProducerRecord<>("topic", ...)`.
fn record(n: Node, src: &[u8]) -> Option<Node> {
    let made = n.ty() == b"object_creation_expression"
        && n.field(b"type")?.text_str(src).split('<').next() == Some("ProducerRecord");
    n.field(b"arguments")
        .filter(|_| made)?
        .children()
        .first()
        .copied()
}

/// What the file says its names hold.
struct Clients<'a> {
    /// The types a name is declared with, or made by `new T(...)` or `T(...)`.
    types: HashMap<&'a str, HashSet<&'a str>>,
    /// The names on the lines that make a client with `kafka.producer()` or
    /// `kafka.consumer()`.
    made: HashSet<&'a str>,
    /// Each name given such a client, with `producer` or `consumer`.
    roles: HashSet<(&'a str, &'a str)>,
}

impl<'a> Clients<'a> {
    fn new(f: &'a File) -> Self {
        let text = std::str::from_utf8(&f.content).unwrap_or("");
        let declared = match f.language.as_str() {
            // KafkaTemplate<String, String> template
            "Java" => {
                re!(r"\b(?P<type>[A-Z]\w*)\s*(?:<[^;(){}=]*>)?\s+(?P<name>[a-z_]\w*)\s*[=;,):]")
            }
            // producer = KafkaProducer(...), consumer: Consumer
            "Python" => re!(
                r"\b(?P<name>[A-Za-z_]\w*)\s*(?:=\s*(?:await\s+)?|:\s*)(?:\w+\.)*(?P<type>[A-Z]\w*)\b"
            ),
            _ => re!(
                r"\b(?P<name>[A-Za-z_$][\w$]*)\s*(?:=\s*new\s+|\??:\s*)(?:\w+\.)*(?P<type>[A-Z]\w*)\b"
            ),
        };
        let mut types: HashMap<_, HashSet<_>> = HashMap::new();
        for c in declared.captures_iter(text) {
            if let (Some(name), Some(kind)) = (c.name("name"), c.name("type")) {
                // These say nothing about the client.
                if !matches!(
                    kind.as_str(),
                    "Any" | "Optional" | "Union" | "None" | "Annotated"
                ) {
                    types
                        .entry(name.as_str())
                        .or_default()
                        .insert(kind.as_str());
                }
            }
        }
        let made = text
            .split(['\n', ';'])
            .filter(|line| line.contains(".producer(") || line.contains(".consumer("))
            .flat_map(|line| line.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$'))
            .collect();
        // const p = kafka.producer(); this.c = new Kafka({}).consumer({})
        let roles = re!(
            r"(?P<name>[\w$]+)\s*(?::\s*[\w.]+\s*)?=\s*(?:await\s+)?(?:new\s+)?[\w$.]+(?:\([^()]*\))?\.(?P<role>producer|consumer)\("
        )
        .captures_iter(text)
        .filter_map(|c| Some((c.name("name")?.as_str(), c.name("role")?.as_str())))
        .collect();
        Self { types, made, roles }
    }

    /// Whether every type the file gives a name is one of those, or None
    /// when it gives none.
    fn typed(&self, name: &str, fits: impl Fn(&str) -> bool) -> Option<bool> {
        self.types
            .get(name)
            .map(|types| types.iter().all(|t| fits(t)))
    }

    /// Whether a Java receiver is a Spring template, whose `send` takes the
    /// topic first. A plain producer takes only a record.
    fn template(&self, object: &str) -> bool {
        let name = object.rsplit('.').next().unwrap_or(object);
        self.typed(name, |t| {
            ["KafkaTemplate", "KafkaOperations", "KafkaProducerTemplate"]
                .iter()
                .any(|kind| t.ends_with(kind))
        })
        .unwrap_or_else(|| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with("kafkatemplate") || lower.ends_with("kafkaoperations")
        })
    }

    /// Whether a Python or JavaScript name holds a client of a kind: the file
    /// makes it one, or it is called that. `emailProducer` may be anything.
    fn holds(&self, object: &str, kind: &str) -> bool {
        let name = object.rsplit('.').next().unwrap_or(object);
        let client = |t: &str| {
            let t = t.to_ascii_lowercase();
            t.strip_suffix(kind).is_some_and(|rest| {
                let known = ["", "aio", "avro", "serializing", "deserializing", "share"];
                rest.contains("kafka") || known.contains(&rest.trim_start_matches("test"))
            })
        };
        if let Some(true) = self.typed(name, client) {
            return true;
        }
        // new Kafka(...).producer()
        let typed = self.typed(name, |t| t.contains("Kafka") || client(t));
        if self.roles.contains(&(name, kind)) && typed != Some(false) {
            return true;
        }
        let lower = name.to_ascii_lowercase();
        lower.ends_with(kind)
            && typed.unwrap_or_else(|| {
                let plain: String = lower.split('_').collect();
                ["", "aio", "kafka", "share"]
                    .iter()
                    .any(|prefix| plain.strip_prefix(prefix) == Some(kind))
                    || self.made.contains(name)
            })
    }
}

fn python(n: Node, src: &[u8], clients: &Clients, add: &mut Add) {
    if n.ty() != b"call" {
        return;
    }
    let (Some(function), Some(arguments)) = (n.field(b"function"), n.field(b"arguments")) else {
        return;
    };
    let text = function.text_str(src);
    let (object, name) = text.rsplit_once('.').unwrap_or(("", text));
    let arguments = arguments.children();
    let first = arguments
        .first()
        .copied()
        .filter(|a| a.ty() != b"keyword_argument");
    let kind = match name {
        "send" | "send_and_wait" | "produce" if clients.holds(object, "producer") => "EMITS",
        "subscribe" if clients.holds(object, "consumer") => "LISTENS_ON",
        "KafkaConsumer" | "AIOKafkaConsumer" => {
            // Every positional argument is a topic.
            for a in arguments {
                if let Some(name) = topic(a, src) {
                    add("LISTENS_ON", name, a.start());
                }
            }
            return;
        }
        _ => return,
    };
    let named = arguments.iter().copied().find_map(|a| {
        let key = a.field(b"name").filter(|_| a.ty() == b"keyword_argument")?;
        matches!(key.text(src), b"topic" | b"topics")
            .then(|| a.field(b"value"))
            .flatten()
    });
    if let Some(value) = first.or(named) {
        each(value, src, kind, add);
    }
}

fn script(n: Node, src: &[u8], clients: &Clients, add: &mut Add) {
    if n.ty() != b"call_expression" {
        return;
    }
    let method = n.field(b"function").and_then(|f| {
        f.field(b"object")
            .zip(f.field(b"property"))
            .map(|(o, p)| (o.text_str(src), p.text_str(src)))
    });
    let kind = match &method {
        Some((o, "send")) if clients.holds(o, "producer") => "EMITS",
        Some((o, "subscribe")) if clients.holds(o, "consumer") => "LISTENS_ON",
        _ => return,
    };
    let object = n
        .field(b"arguments")
        .and_then(|a| a.children().first().copied())
        .filter(|o| o.ty() == b"object");
    for pair in object
        .into_iter()
        .flat_map(|o| o.children())
        .filter(|p| p.ty() == b"pair")
    {
        let key = pair.field(b"key").map(|k| k.text(src));
        if matches!(key, Some(b"topic" | b"topics")) {
            if let Some(value) = pair.field(b"value") {
                each(value, src, kind, add);
            }
        }
    }
}
