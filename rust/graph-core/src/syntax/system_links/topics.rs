//! Kafka topics named by a literal: the producer EMITS and the consumer
//! LISTENS_ON the channel endpoint of the topic, the one other pub/sub calls
//! share. Only calls and annotations of a Kafka client the file imports
//! count, since `send` and `subscribe` mean anything elsewhere.
use super::*;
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
    let clients = match f.language.as_str() {
        "JavaScript" | "TypeScript" => clients(src),
        _ => HashSet::new(),
    };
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
        "Java" => java(n, src, &mut add),
        "Python" => python(n, src, &mut add),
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

fn java(n: Node, src: &[u8], add: &mut Add) {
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
            if !matches!(method, "send" | "sendAndReceive" | "sendDefault") {
                return;
            }
            let Some(first) = n
                .field(b"arguments")
                .and_then(|a| a.children().first().copied())
            else {
                return;
            };
            let object = n.field(b"object").map_or("", |o| o.text_str(src));
            let object = object.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            // `kafkaMailer.send("bob")` names no topic.
            let client = object.contains("kafka")
                && ["template", "producer", "kafka", "operations", "sender"]
                    .iter()
                    .any(|end| object.ends_with(end));
            if let Some(name) = record(first, src).or(client.then_some(first)) {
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

/// The names on the lines that make a client with `kafka.producer()` or
/// `kafka.consumer()`.
fn clients(src: &[u8]) -> HashSet<&str> {
    std::str::from_utf8(src)
        .unwrap_or("")
        .split(['\n', ';'])
        .filter(|line| line.contains(".producer(") || line.contains(".consumer("))
        .flat_map(|line| line.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$'))
        .collect()
}

/// Whether a JavaScript name holds a client of a kind: the kind itself, or a
/// longer name the file gives one.
fn made_by(object: &str, kind: &str, clients: &HashSet<&str>) -> bool {
    let name = object.rsplit('.').next().unwrap_or(object);
    let lower = name.to_ascii_lowercase();
    lower == kind
        || lower.strip_prefix("kafka") == Some(kind)
        || lower.ends_with(kind) && clients.contains(name)
}

fn python(n: Node, src: &[u8], add: &mut Add) {
    if n.ty() != b"call" {
        return;
    }
    let (Some(function), Some(arguments)) = (n.field(b"function"), n.field(b"arguments")) else {
        return;
    };
    let text = function.text_str(src);
    let (object, name) = text.rsplit_once('.').unwrap_or(("", text));
    let object = object.to_ascii_lowercase();
    let arguments = arguments.children();
    let first = arguments
        .first()
        .copied()
        .filter(|a| a.ty() != b"keyword_argument");
    let kind = match name {
        "send" | "send_and_wait" | "produce" if object.contains("producer") => "EMITS",
        "subscribe" if object.contains("consumer") => "LISTENS_ON",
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

fn script(n: Node, src: &[u8], clients: &HashSet<&str>, add: &mut Add) {
    if n.ty() != b"call_expression" {
        return;
    }
    let method = n.field(b"function").and_then(|f| {
        f.field(b"object")
            .zip(f.field(b"property"))
            .map(|(o, p)| (o.text_str(src), p.text_str(src)))
    });
    let kind = match &method {
        Some((o, "send")) if made_by(o, "producer", clients) => "EMITS",
        Some((o, "subscribe")) if made_by(o, "consumer", clients) => "LISTENS_ON",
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
