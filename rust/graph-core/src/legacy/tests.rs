use super::*;

fn graph(files: &[(&str, &str, &str)]) -> (Inventory, Vec<Relation>) {
    let mut inv = Inventory::default();
    for &(language, path, content) in files {
        inv.files.push(File {
            language: language.into(),
            path: path.into(),
            id: format!("repo:file:{path}"),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate_with_options(&mut inv, 2, false);
    let mut edges = Vec::new();
    resolve(&inv, &mut |r| edges.push(r));
    (inv, edges)
}

#[test]
fn cobol_uses_procedure_scope_and_literal_operands() {
    let (inv, edges) = graph(&[
        ("COBOL", "app.COBOL", r#"000100 PROGRAM-ID. APP.
000200 DATA DIVISION.
000300 WORKING-STORAGE SECTION.
000400 COPY 'fields.cpy'.
000500 PROCEDURE DIVISION.
000600*    CALL "NO".
000700     PERFORM RUN-IT.
000800 RUN-IT SECTION.
000900     PERFORM STEP-1.
001000 STEP-1.
001100     DISPLAY "CALL 'NO'" *> CALL 'NO'
001200     CALL NO.
001300     CALL 'ok'.
001400     EXIT.
001500 END PROGRAM APP.
"#),
        ("COBOL", "FIELDS.CPY", "       01 ID PIC 99."),
        ("COBOL", "other.cbl", "program-id. OK.\nprocedure division.\nSTEP-1.\nexit.\nend program OK.\nprogram-id. NO.\nprocedure division.\ngoback."),
    ]);
    assert!(inv.failures.is_empty());
    let s = &inv.files[0].symbols;
    assert_eq!(s.len(), 3);
    assert_eq!(
        (s[2].qualified_name.as_str(), s[2].start_line, s[2].end_line),
        ("APP.RUN-IT.STEP-1", 10, 14)
    );
    assert_eq!(s[2].container_id.as_str(), s[1].id);
    assert_eq!(edges.len(), 4, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[1].id);
    assert_eq!(edges[1].to_id, s[1].id);
    assert_eq!(edges[2].to_id, s[2].id);
    assert_eq!(edges[3].to_id, inv.files[2].symbols[0].id);
    assert_eq!(edges[3].evidence[0].start_line, 13);
}

#[test]
fn fortran_use_bindings_are_lexical_and_case_insensitive() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "one.f03",
            "module alpha\ncontains\nsubroutine post\nend\nreal function scale(x)\nend\nend module",
        ),
        (
            "Fortran",
            "two.F95",
            "module beta\ncontains\nsubroutine post\nend\nend module",
        ),
        (
            "Fortran",
            "users.F08",
            r#"program Driver
use :: ALPHA, only: send => post, &
    & value => SCALE
implicit none
call send(value(2))
call post()
x = scale(2)
print *, 'call send()'
contains
subroutine child
call send() ! call post()
end subroutine
end program
subroutine other
use beta
call post()
call send()
end
"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let users = &inv.files[2].symbols;
    let alpha = &inv.files[0].symbols;
    let beta = &inv.files[1].symbols;
    let pairs: Vec<_> = edges.iter().map(|e| (&e.from_id, &e.to_id)).collect();
    assert_eq!(
        pairs,
        [
            (&inv.files[2].id, &alpha[0].id),
            (&inv.files[2].id, &beta[0].id),
            (&users[0].id, &alpha[1].id),
            (&users[0].id, &alpha[2].id),
            (&users[1].id, &alpha[1].id),
            (&users[2].id, &beta[1].id)
        ]
    );
}

#[test]
fn fixed_form_comments_continuation_and_arrays() {
    let (inv, edges) = graph(&[
        ("Fortran", "main.F", "      PROGRAM P\n      INTEGER VALUES(4)\nC     CALL DOIT\n  100 CALL\n     + DOIT(VALUES(1))\n      END\n"),
        ("Fortran", "util.f90", "subroutine doit(x)\nend\nfunction values(x)\nend"),
    ]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[1].symbols[0].id);
    assert_eq!(edges[0].evidence[0].start_line, 4);
}

#[test]
fn ambiguous_or_unparseable_inputs_never_invent_targets() {
    let (inv, edges) = graph(&[
        (
            "COBOL",
            "first.cbl",
            "PROGRAM-ID. MAIN.\nPROCEDURE DIVISION.\nCALL 'SUB'.",
        ),
        ("COBOL", "second.cob", "PROGRAM-ID. SUB."),
        ("COBOL", "third.cob", "PROGRAM-ID. sub."),
        ("COBOL", "bad.cob", "PROGRAM-ID."),
        ("Fortran", "bad.f90", "program unfinished\ncall nowhere()"),
    ]);
    assert!(edges.is_empty());
    assert_eq!(inv.failures.len(), 2);
    assert!(inv.failures.iter().all(|f| f.code == "E_PARSE_ERROR"));
}
