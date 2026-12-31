//! Roslyn resolves these calls despite other declarations of the same name.
use super::*;

fn check(source: &str, expected: &[(usize, usize)]) {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            id: "file:Probe.cs".into(),
            path: "Probe.cs".into(),
            language: "C#".into(),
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
    calls.sort_by_key(|e| e.0);
    assert_eq!(
        calls,
        expected
            .iter()
            .map(|&(from, to)| (from, to, 0.83))
            .collect::<Vec<_>>()
    );
}

#[test]
fn phase1_dotnet_banner() {
    if !crate::next::selected("C#") {
        return;
    }
    check(
        r#"public class P {
    public void Banner(int n) { Format(); }
    public void Banner(int n, string s) { Pad(); }
    void Format() {}
    void Pad() {}
    public void OneArg() { Banner(1); }
    public void TwoArgs() { Banner(1, "x"); }
}"#,
        &[(6, 2), (7, 3)],
    );
}

#[test]
fn phase1_dotnet_literal() {
    if !crate::next::selected("C#") {
        return;
    }
    check(
        r#"class OverC {
    void Run(string s) {
        A();
    }
    void Run(int x, int y) {
        B();
    }
    void A() {
    }
    void B() {
    }
    void C1() {
        Run("x");
    }
    void C2() {
        Run(1, 2);
    }
}"#,
        &[(12, 2), (15, 5)],
    );
}

#[test]
fn phase1_dotnet_sibling() {
    if !crate::next::selected("C#") {
        return;
    }
    check(
        r#"using System;
public class Handle {
    public void Pause() {
    }
}
public class U {
    public Action Pause;
    public void Go() {
        Pause();
    }
}
public class V {
    public void Go() {
        Pause();
    }
}
public class Own {
    public void Pause() {
    }
    public void Go() {
        Pause();
    }
}"#,
        &[(20, 18)],
    );
}

#[test]
fn phase1_dotnet_nested() {
    if !crate::next::selected("C#") {
        return;
    }
    check(
        r#"public class OuterCs {
    void A() { B(); }
    void B() {}
    class Inner {
        void B() {}
    }
}"#,
        &[(2, 3)],
    );
}
