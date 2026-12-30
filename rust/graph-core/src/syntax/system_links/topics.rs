//! Kafka topics named by a literal: the producer EMITS and the consumer
//! LISTENS_ON the channel endpoint of the topic, the one other pub/sub calls
//! share. Only calls and annotations of a Kafka client the file imports
//! count, since `send` and `subscribe` mean anything elsewhere.
use super::*;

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
        "JavaScript" | "TypeScript" => any(&[b"kafkajs", b"confluent-kafka-javascript"]),
        _ => false,
    }
}

pub(super) fn resolve(f: &File, root: Node, owners: &Owners, emit: &mut dyn FnMut(Relation)) {
    let src = f.content.as_slice();
    let lines = line_starts(src);
    let mut seen = std::collections::HashSet::new();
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
        _ => script(n, src, &mut add),
    });
}

/// A topic name Kafka accepts. A regular expression or `${...}` is none.
fn topic<'a>(n: Node, src: &'a [u8]) -> Option<&'a str> {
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
        b"object_creation_expression" => {
            let record = n
                .field(b"type")
                .is_some_and(|t| t.text_str(src).split('<').next() == Some("ProducerRecord"));
            if let Some(first) = n
                .field(b"arguments")
                .filter(|_| record)
                .and_then(|a| a.children().first().copied())
            {
                each(first, src, "EMITS", add);
            }
        }
        b"method_invocation" => {
            let object = n
                .field(b"object")
                .map_or(String::new(), |o| o.text_str(src).to_ascii_lowercase());
            let send = n.field(b"name").is_some_and(|m| m.text(src) == b"send")
                && object.contains("kafka");
            if let Some(first) = n
                .field(b"arguments")
                .filter(|_| send)
                .and_then(|a| a.children().first().copied())
            {
                each(first, src, "EMITS", add);
            }
        }
        _ => {}
    }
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

fn script(n: Node, src: &[u8], add: &mut Add) {
    if n.ty() != b"call_expression" {
        return;
    }
    let method = n.field(b"function").and_then(|f| {
        f.field(b"object")
            .zip(f.field(b"property"))
            .map(|(o, p)| (o.text_str(src).to_ascii_lowercase(), p.text_str(src)))
    });
    let kind = match &method {
        Some((o, "send")) if o.contains("producer") => "EMITS",
        Some((o, "subscribe")) if o.contains("consumer") => "LISTENS_ON",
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
