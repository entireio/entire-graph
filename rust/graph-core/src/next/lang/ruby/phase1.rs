//! MRI emits method sends for these value expressions.
use crate::model::{File, Inventory};

fn check(source: &str, expected: &[(usize, usize)]) {
    if !crate::next::selected("Ruby") {
        return;
    }
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:report.rb".into(),
            path: "report.rb".into(),
            language: "Ruby".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let lines: std::collections::HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.start_line))
        .collect();
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" {
                if let (Some(&caller), Some(&target)) = (lines.get(&r.from_id), lines.get(&r.to_id))
                {
                    if expected.iter().any(|(site, _)| *site == caller) {
                        calls.push((caller, target, r.confidence));
                    }
                }
            }
        },
        None,
    );
    calls.sort_by_key(|e| (e.0, e.1));
    assert_eq!(
        calls,
        expected
            .iter()
            .map(|&(from, to)| (from, to, 0.85))
            .collect::<Vec<_>>()
    );
}

#[test]
fn phase1_ruby_interpolate() {
    check(
        r##"class Report
  def item; "ok"; end
  def number(n = 0); n; end
  def pair(a,b); a + b; end
  def line
    "#{item} #{number(1)} #{pair(1,2)}"
  end
  def command
    `echo #{item}`
  end
  def explicit
    "#{self.item}"
  end
  def chained
    "#{item.upcase} #{number(1).to_s}"
  end
end"##,
        &[(5, 2), (5, 3), (5, 4), (8, 2), (11, 2), (14, 2), (14, 3)],
    );
}

#[test]
fn phase1_ruby_hash() {
    check(
        r##"class Report
  def item; 1; end
  def text; "ok"; end
  def state
    {item: item, :label => text}
  end
  def send_to(out)
    out.emit(item: item, :label => text)
  end
  def nested
    {label: text[0]}
  end
end"##,
        &[(4, 2), (4, 3), (7, 2), (7, 3), (10, 3)],
    );
}

#[test]
fn phase1_ruby_command() {
    check(
        r##"class Report
  def puts(message); message; end
  def status
    puts ["ok"].join
  end
end"##,
        &[(3, 2)],
    );
}

#[test]
fn phase1_ruby_argument() {
    check(
        r##"class Report
  def source(path=nil); path; end
  def check(out)
    if File.directory?(source)
      out.emit(:key => source)
    end
  end
end"##,
        &[(3, 2)],
    );
}
