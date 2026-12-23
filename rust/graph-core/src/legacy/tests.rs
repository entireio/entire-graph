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
fn fortran_array_selectors_and_initializers_do_not_create_calls() {
    for decl in [
        "character(len=10) :: values(4)",
        "real(kind=8) :: x = 0, values(4)",
        "integer(kind=4), dimension(2,2) :: values",
        "character(len=10) values(4)",
        "real(kind(1.0d0)) values(3)",
        "character(len=size(a)) values(4)",
        "character*(*) values(4)",
    ] {
        let source = format!("program main\n{decl}\nprint *, values(1)\nend");
        let (inv, edges) = graph(&[
            ("Fortran", "main.f90", &source),
            ("Fortran", "unrelated.f90", "function values(x)\nend"),
        ]);
        assert!(inv.failures.is_empty());
        assert!(edges.is_empty(), "{decl}: {edges:?}");
    }
}

#[test]
fn fortran_substrings_are_not_calls_but_nested_functions_are() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
character(len=8) :: label
character(len=8), external :: decorate
print *, label(1:2), label (:), label(1:)
print *, decorate(label(:bound()))
print *, total([integer :: 1,2])
end",
        ),
        (
            "Fortran",
            "other.f90",
            "function label(x)
end
character(len=8) function decorate(s)
end
integer function bound()
end
integer function total(x)
end",
        ),
    ]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 3, "{edges:?}");
    for (edge, function) in edges.iter().zip(&inv.files[1].symbols[1..]) {
        assert_eq!(edge.to_id, function.id);
    }
}

#[test]
fn fixed_form_comments_continuation_and_arrays() {
    let (inv, edges) = graph(&[
        ("Fortran", "main.F", "      PROGRAM P\n      INTEGER VALUES(4)\nC     CALL DOIT\n  100 CALL\n     + DOIT(VALUES(1))\n  ! indented comment\n      END\n"),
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

#[test]
fn cobol_continuations_keep_the_verb_line_and_paragraph() {
    let (inv, edges) = graph(&[
        (
            "COBOL",
            "caller.cob",
            r#"       PROGRAM-ID. APP.
       COPY
           DATA-ITEMS.
       PROCEDURE DIVISION.
       FIRST-PARA.
           DISPLAY
               WS-NAME.
           CALL
      * comment
               "CHECKER" USING
               WS-AREA.
           MOVE 1 TO
               WS-TOTAL.
           PERFORM
               NEXT-PARA.
       NEXT-PARA.
           EXIT.
"#,
        ),
        ("COBOL", "data-items.cpy", "01 WS-NAME PIC X."),
        ("COBOL", "checker.cbl", "PROGRAM-ID. CHECKER."),
    ]);
    let caller = &inv.files[0];
    assert!(inv.failures.is_empty());
    assert_eq!(caller.symbols.len(), 3);
    assert_eq!(caller.symbols[1].name, "FIRST-PARA");
    assert_eq!(caller.symbols[1].end_line, 15);
    assert_eq!(edges.len(), 3, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[1].id);
    assert_eq!(edges[0].evidence[0].start_line, 2);
    assert_eq!(edges[1].from_id, caller.symbols[1].id);
    assert_eq!(edges[1].to_id, inv.files[2].symbols[0].id);
    assert_eq!(edges[1].evidence[0].start_line, 8);
    assert_eq!(edges[2].from_id, caller.symbols[1].id);
    assert_eq!(edges[2].to_id, caller.symbols[2].id);
    assert_eq!(edges[2].evidence[0].start_line, 14);
}

#[test]
fn fortran_public_use_association_preserves_renames_and_visibility() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "caller.f90",
            r#"program run
use api, only: send => record
use wrapper
call send
call hidden
call post
call blocked
end program"#,
        ),
        (
            "Fortran",
            "api.f90",
            r#"module api
use wrapper, only: record
private
public :: record
end module"#,
        ),
        (
            "Fortran",
            "wrapper.f90",
            r#"module wrapper
use implementation, record => post
private :: hidden
end module"#,
        ),
        (
            "Fortran",
            "impl.f90",
            r#"module implementation
private :: blocked
contains
subroutine post
end
subroutine hidden
end
subroutine blocked
end
end module"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].to_id, inv.files[3].symbols[1].id);
    assert_eq!(calls[0].evidence[0].detail, "send");
}

#[test]
fn fortran_diamond_imports_deduplicate_but_distinct_targets_conflict() {
    let (inv, edges) = graph(&[(
        "Fortran",
        "all.f90",
        r#"module a
contains
subroutine post
end
end module
module b
contains
subroutine post
end
end module
module first
use a
end module
module second
use a
end module
module ring
use loop
end module
module loop
use ring
end module
program run
use first
use second
call post
end
subroutine ambiguous
use first
use b
call post
end
subroutine cyclic
use ring
call post
end"#,
    )]);
    assert!(inv.failures.is_empty());
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].to_id, inv.files[0].symbols[1].id);
}

#[test]
fn anonymous_fixed_main_and_generic_interface_containment() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f",
            "C example\n      INTEGER I\n      CALL AUDIT(I)\n      END\n",
        ),
        ("Fortran", "audit.f90", "subroutine audit(i)\nend\n"),
        (
            "Fortran",
            "ops.f90",
            r#"module ops
interface operator(.plus.)
end interface operator(.plus.)
interface assignment (=)
end interface assignment (=)
end module"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let main = &inv.files[0].symbols[0];
    assert_eq!(main.kind.as_str(), "program");
    assert_eq!(
        (main.name.as_str(), main.start_line, main.end_line),
        ("anonymous", 2, 4)
    );
    assert_eq!(edges[0].from_id, main.id);
    let ops = &inv.files[2].symbols;
    assert_eq!(ops[1].qualified_name, "ops.operator(plus)");
    assert_eq!(ops[2].qualified_name, "ops.assignment(=)");
    assert_eq!(ops[1].container_id.as_str(), ops[0].id);
    assert_eq!(ops[2].container_id.as_str(), ops[0].id);
}

#[test]
fn cached_references_allow_boundary_suffix_but_require_declared_prefix() {
    let (mut inv, _) = graph(&[(
        "Fortran",
        "tool.f90",
        "integer function handle_tool()\nend\n",
    )]);
    let f = &mut inv.files[0];
    assert_eq!(f.symbols[1].kind.as_str(), "tool");
    assert!(cached_references(f).is_ok());
    f.symbols.remove(0);
    assert!(cached_references(f).is_err());
    f.symbols.clear();
    assert!(cached_references(f).is_err());
}

#[test]
fn free_cobol_preserves_long_indented_sentences() {
    let source = format!(
        "program-id. APP.\nprocedure division.\n{}CALL 'SUB'.\n{}PERFORM FINISH.\nFINISH.\nEXIT.\n",
        " ".repeat(80),
        " ".repeat(80)
    );
    let (inv, edges) = graph(&[
        ("COBOL", "free.cbl", &source),
        ("COBOL", "sub.cbl", "program-id. SUB."),
    ]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].to_id, inv.files[1].symbols[0].id);
    assert_eq!(edges[1].to_id, inv.files[0].symbols[1].id);
}

#[test]
fn numeric_paragraphs_are_targets_but_loop_counts_are_not() {
    let (inv, edges) = graph(&[("COBOL", "run.cbl",
        "PROGRAM-ID. APP.\nPROCEDURE DIVISION.\nPERFORM 1000.\nPERFORM 1000 TIMES DISPLAY 'hi' END-PERFORM.\nCOMPUTE R = B * 1.05.\nADD .25 TO R.\n1000.\nEXIT.\n")]);
    assert_eq!(inv.files[0].symbols.len(), 2);
    assert!(inv.failures.is_empty());
    let target = inv.files[0]
        .symbols
        .iter()
        .find(|s| s.name == "1000")
        .unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].to_id, target.id);
    assert_eq!(edges[0].evidence.len(), 1);
    assert_eq!(edges[0].evidence[0].start_line, 3);
}

#[test]
fn blank_sequence_area_with_identification_tags() {
    let source = format!(
        "{:<72}CHG00001\n{:<72}CHG00002\n{:<72}GHOST.\n{:<72}CHG00004\n",
        "       PROGRAM-ID. APP.",
        "       PROCEDURE DIVISION.",
        "           CONTINUE.",
        "           CALL 'SUB'."
    );
    let (inv, edges) = graph(&[
        ("COBOL", "app.cbl", &source),
        ("COBOL", "sub.cbl", "program-id. SUB."),
    ]);
    assert!(inv.failures.is_empty());
    assert_eq!(inv.files[0].symbols.len(), 1);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].to_id, inv.files[1].symbols[0].id);
}

#[test]
fn numbered_cobol_ignores_sequence_tail_until_source_format_switches() {
    let source = format!(
        "   100 PROGRAM-ID. APP.\n   200 PROCEDURE DIVISION.\n{:<72}CALL 'SUB'.\n       >>SOURCE FORMAT IS FREE\n{}CALL 'SUB'.\n",
        "   300     CONTINUE.", " ".repeat(80)
    );
    let (inv, edges) = graph(&[
        ("COBOL", "mixed.cbl", &source),
        ("COBOL", "sub.cbl", "program-id. SUB."),
    ]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].evidence[0].start_line, 5);
}

#[test]
fn unpadded_fortran_preserves_c_statements_and_skips_comment_markers() {
    let (inv, edges) = graph(&[(
        "Fortran",
        "driver.F",
        r#"program driver
character names(3)
C     CALL ignored
call emit(names(1))
contains
subroutine emit(x)
end
subroutine ignored
end
function names(i)
end
end program"#,
    )]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[0].symbols[1].id);
}

#[test]
fn unnamed_interfaces_export_procedures_to_the_enclosing_module() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "api.f90",
            "module api\ninterface\nsubroutine post()\nend subroutine\nend interface\nend module",
        ),
        (
            "Fortran",
            "run.f90",
            "program run\nuse api, only: post\ncall post()\nend program",
        ),
    ]);
    assert!(inv.failures.is_empty());
    let target = inv.files[0]
        .symbols
        .iter()
        .find(|s| s.name == "post")
        .unwrap();
    assert!(
        edges
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id == target.id),
        "{edges:?}"
    );
}

#[test]
fn generic_interface_shares_its_name_with_a_specific_procedure() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "module.f90",
            r#"module ledger
interface post
module procedure POST
end interface
contains
subroutine POST(x)
end subroutine
end module"#,
        ),
        (
            "Fortran",
            "user.f90",
            "program user\nuse ledger, only: send => post\ncall send(1)\nend",
        ),
    ]);
    assert!(inv.failures.is_empty());
    let generic = &inv.files[0].symbols[1];
    assert_eq!(generic.kind.as_str(), "interface");
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[1].kind, "CALLS");
    assert_eq!(edges[1].to_id, generic.id);
}

#[test]
fn fortran_submodule_and_separate_procedure_scopes() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "parent.f08",
            r#"module ledger
interface
    module subroutine post()
    end subroutine
end interface
end module ledger"#,
        ),
        (
            "Fortran",
            "child.f08",
            r#"submodule (ledger) implementation
contains
    module procedure post
        call audit()
    end procedure post
    subroutine audit()
    end subroutine
end submodule implementation"#,
        ),
        (
            "Fortran",
            "descendant.F08",
            r#"SUBMODULE (ledger : implementation) helpers
CONTAINS
    MODULE FUNCTION calc()
    END FUNCTION
ENDSUBMODULE helpers"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let child = &inv.files[1].symbols;
    assert_eq!(child.len(), 3);
    assert_eq!(child[0].kind.as_str(), "submodule");
    assert_eq!(child[0].end_line, 8);
    assert_eq!(child[1].kind.as_str(), "procedure");
    assert_eq!(child[1].qualified_name, "implementation.post");
    assert_eq!((child[1].start_line, child[1].end_line), (3, 5));
    assert_eq!(child[2].qualified_name, "implementation.audit");
    assert_eq!(child[1].container_id.as_str(), child[0].id);
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].from_id, child[1].id);
    assert_eq!(edges[0].to_id, child[2].id);
    assert_eq!(inv.files[2].symbols[1].qualified_name, "helpers.calc");
}

#[test]
fn fortran_block_data_units_close_before_the_next_program_unit() {
    let (inv, _) = graph(&[(
        "Fortran",
        "init.f08",
        r#"block data defaults
    common /settings/ count
    data count /1/
end block data defaults
BLOCKDATA
ENDBLOCKDATA
program runner
    block
    end block
end program"#,
    )]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = &inv.files[0].symbols;
    assert_eq!(symbols.len(), 3);
    assert_eq!(symbols[0].kind.as_str(), "block_data");
    assert_eq!(symbols[0].qualified_name, "defaults");
    assert_eq!(symbols[0].end_line, 4);
    assert_eq!(symbols[1].kind.as_str(), "block_data");
    assert_eq!(symbols[1].qualified_name, "anonymous");
    assert_eq!(symbols[1].end_line, 6);
    assert_eq!(symbols[2].qualified_name, "runner");
    assert_eq!(symbols[2].end_line, 10);
}

#[test]
fn cobol_perform_qualified_paragraphs_use_only_the_named_section() {
    let (inv, edges) = graph(&[(
        "COBOL",
        "app.cbl",
        "PROGRAM-ID. APP.
PROCEDURE DIVISION.
    PERFORM PROCESS-ITEM.
    PERFORM process-item OF FIRST-section.
    PERFORM PROCESS-ITEM
        in second-section.
    PERFORM PROCESS-ITEM OF OTHER-SECTION.
    PERFORM UNIQUE-ITEM OF FIRST-SECTION.
    PERFORM PROCESS-ITEM OF FIRST-SECTION TIMES.
FIRST-SECTION SECTION.
PROCESS-ITEM.
    EXIT.
SECOND-SECTION SECTION.
PROCESS-ITEM.
    EXIT.
UNIQUE-ITEM.
    EXIT.",
    )]);
    assert!(inv.failures.is_empty());
    let s = &inv.files[0].symbols;
    assert_eq!(edges.len(), 2, "{edges:?}");
    for (edge, target, line) in [(&edges[0], &s[2], 4), (&edges[1], &s[4], 5)] {
        assert_eq!(edge.to_id, target.id);
        assert_eq!(edge.evidence[0].start_line, line);
    }
}

#[test]
fn fortran_continued_literals_mask_calls_and_preserve_following_code() {
    for (path, source) in [
        ("main.f90", "program main\nprint *, 'text &\n! comment\n&helper(1) '' ! ; &\n&helper(2)', work(3)\nend"),
        ("main.f", "      program main\n      print *, \"text\nC     comment\n     +!helper(1) \"\" ; helper(2)\", work(3)\n      end"),
    ] {
        let (inv, edges) = graph(&[
            ("Fortran", path, source),
            ("Fortran", "helpers.f90", "function helper(x)\nend\npure real(kind(1.0d0)) function work(x)\nend function"),
        ]);
        assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
        assert_eq!(edges.len(), 1, "{path}: {edges:?}");
        assert_eq!(edges[0].to_id, inv.files[1].symbols[1].id);
        assert_eq!(edges[0].evidence[0].start_line, 2);
    }
}

#[test]
fn fortran_imported_array_bindings_follow_visibility_and_renames() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "data.f90",
            "module data
integer :: values(10)
integer, private :: hidden(10)
integer :: secret(10)
private :: secret
end module
module wrapper
use data
end module
module api
private
integer, dimension(2, 3), public :: grid
end module",
        ),
        (
            "Fortran",
            "externals.f90",
            "function values(i)
end
function hidden(i)
end
function secret(i)
end
function grid(i,j)
end
function alias(i)
end",
        ),
        (
            "Fortran",
            "main.f90",
            "program main
use wrapper
use api
print *, values(1), hidden(1), secret(1), grid(1,2)
end
subroutine renamed
use data, alias => values
print *, alias(1), values(1)
end
subroutine filtered
use data, only: values
print *, values(1), grid(1,2)
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 4, "{calls:?}");
    for (call, (owner, target)) in calls.iter().zip([(0, 1), (0, 2), (1, 0), (2, 3)]) {
        assert_eq!(call.from_id, inv.files[2].symbols[owner].id);
        assert_eq!(call.to_id, inv.files[1].symbols[target].id);
    }
}

#[test]
fn fortran_submodules_inherit_private_members_arrays_and_imports() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "parent.f08",
            "module ledger
use api, only: send => transmit
private
integer :: amounts(4)
interface
    module subroutine post()
    end subroutine
end interface
contains
subroutine helper()
end
end module",
        ),
        (
            "Fortran",
            "child.f08",
            "submodule (LEDGER) implementation
contains
module procedure post
    call helper()
end procedure
subroutine audit()
end
end submodule",
        ),
        (
            "Fortran",
            "grandchild.f08",
            "submodule (ledger : IMPLEMENTATION) nested
contains
subroutine report()
    call audit()
    call helper()
    call send()
    print *, amounts(1)
    call outside()
end
end submodule",
        ),
        (
            "Fortran",
            "api.f08",
            "module api
contains
subroutine transmit()
end
end module",
        ),
        (
            "Fortran",
            "others.f08",
            "submodule (other) implementation
contains
subroutine audit()
end
end submodule
subroutine helper()
end
function amounts(i)
end
subroutine outside()
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 5, "{calls:?}");
    for (edge, (file, symbol)) in calls.iter().zip([(0, 3), (1, 2), (0, 3), (3, 1), (4, 4)]) {
        assert_eq!(edge.to_id, inv.files[file].symbols[symbol].id);
    }
}

#[test]
fn fortran_cyclic_submodule_hosts_do_not_resolve_an_external() {
    let (_, edges) = graph(&[(
        "Fortran",
        "cycle.f08",
        "submodule (root:y) x
contains
subroutine caller()
    call helper()
end
end submodule
submodule (root:x) y
end submodule
subroutine helper()
end",
    )]);
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn fortran_explicit_intrinsics_shadow_externals_by_scope() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
INTRINSIC :: SIN, cos
intrinsic random_number
print *, sin(1.0), cos(1.0)
call random_number(x)
contains
subroutine inherited()
print *, sin(1.0)
end
subroutine override()
real, external :: sin
external cos
print *, sin(1.0), cos(1.0)
end
end",
        ),
        (
            "Fortran",
            "api.f90",
            "module api
real, intrinsic :: sin
real, external :: cos
end module
subroutine consumer()
use api, calculate => cos
print *, sin(1.0), calculate(1.0)
end",
        ),
        (
            "Fortran",
            "other.f90",
            "function sin(x)
end
function cos(x)
end
subroutine random_number(x)
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 3, "{calls:?}");
    for (edge, (file, caller, target)) in calls.iter().zip([(0, 2, 0), (0, 2, 1), (1, 1, 1)]) {
        assert_eq!(edge.from_id, inv.files[file].symbols[caller].id);
        assert_eq!(edge.to_id, inv.files[2].symbols[target].id);
    }
}

#[test]
fn fortran_dummy_callbacks_do_not_resolve_by_external_name() {
    let (inv, edges) = graph(&[(
        "Fortran",
        "callbacks.f90",
        "subroutine run(SEND, scale)
external :: send
real, external :: scale
call send(scale(2.0))
end
subroutine send(value)
end
function scale(value)
end",
    )]);
    assert!(inv.failures.is_empty());
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn fortran_implicit_intrinsics_precede_only_the_external_fallback() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
real :: a(2)
print *, SIN(1.0), max(1,2), size(a), dsqrt(4.0d0)
call random_number(a)
end
subroutine overrides()
external :: sin, random_number
print *, sin(1.0)
call random_number(a)
end",
        ),
        (
            "Fortran",
            "external.f90",
            "function sin(x)
end
function max(x,y)
end
function size(a)
end
function dsqrt(x)
end
subroutine random_number(x)
end",
        ),
        (
            "Fortran",
            "local.f90",
            "module api
contains
function size(x)
end
subroutine inner()
print *, size(2)
end
end module
subroutine consumer()
use api, only: max => size
print *, max(3), sin(2.0)
contains
function sin(x)
end
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 5, "{calls:?}");
    for (edge, (file, target)) in calls.iter().zip([(1, 0), (1, 4), (2, 1), (2, 1), (2, 4)]) {
        assert_eq!(edge.to_id, inv.files[file].symbols[target].id);
    }
}

#[test]
fn fortran_intrinsics_must_match_the_procedure_kind() {
    let (inv, edges) = graph(&[(
        "Fortran",
        "opposite.f90",
        "program main
call sin(x)
print *, random_number(x)
end
subroutine sin(x)
end
function random_number(x)
end",
    )]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 2, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[0].symbols[1].id);
    assert_eq!(edges[1].to_id, inv.files[0].symbols[2].id);
}

#[test]
fn fortran_derived_type_constructors_block_only_unbound_calls() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
use shapes
type :: point
integer :: x
end type
type(point) :: p
p = point(1)
print *, circle(1), hidden(1), square(2)
end",
        ),
        (
            "Fortran",
            "shapes.f90",
            "module shapes
type :: circle
integer :: radius
end type
type, private :: hidden
integer :: value
end type
type :: square
integer :: side
end type
interface square
module procedure build_square
end interface
contains
function build_square(x)
end
end module",
        ),
        (
            "Fortran",
            "external.f90",
            "function point(x)
end
function circle(x)
end
function hidden(x)
end
function square(x)
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].to_id, inv.files[2].symbols[2].id);
    assert_eq!(calls[1].to_id, inv.files[1].symbols[4].id);
}

#[test]
fn fortran_scans_specification_expressions_without_calling_declarators() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "width.f90",
            "module widths
contains
pure integer function width()
end function
subroutine run()
real :: work(width())
real, dimension(1:width(),2) :: buffer
character(len=width()) :: message
integer indexes(width()), more(2*width())
character*(width()) legacy
type(box(width())) :: packet
print *, work(1), buffer(1,1), indexes(1), more(1)
end subroutine
character(len=width()) function title()
end function
end module",
        ),
        (
            "Fortran",
            "other.f90",
            "function work(i)
end
function buffer(i,j)
end
function indexes(i)
end
function more(i)
end
function dimension(i)
end
function character(i)
end
function box(i)
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = &inv.files[0].symbols;
    assert_eq!(edges.len(), 8, "{edges:?}");
    for (edge, line) in edges.iter().zip([6, 7, 8, 9, 9, 10, 11, 14]) {
        assert_eq!(edge.from_id, symbols[if line == 14 { 3 } else { 2 }].id);
        assert_eq!(edge.to_id, symbols[1].id);
        assert_eq!(edge.evidence[0].start_line, line);
    }
}

#[test]
fn fortran_statement_heads_do_not_hide_real_keyword_named_functions() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
write(*,*) 1
write(unit=channel(),fmt=*) write(1)
read(unit=channel(),fmt=*) x
if (ready()) write(*,*) read(2)
call consume(open(3))
print *, close(4)
named: do while (ready())
exit
end do named
end",
        ),
        (
            "Fortran",
            "helpers.f90",
            "function channel()
end
function write(i)
end
function read(i)
end
function ready()
end
subroutine consume(x)
end
function open(i)
end
function close(i)
end
function if(i)
end
function while(i)
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(edges.len(), 9, "{edges:?}");
    for (edge, index) in edges.iter().zip([0, 1, 0, 3, 2, 4, 5, 6, 3]) {
        assert_eq!(edge.to_id, inv.files[1].symbols[index].id);
    }
}

#[test]
fn fortran_io_control_lists_scan_nested_expressions() {
    for keyword in [
        "open",
        "close",
        "inquire",
        "wait",
        "rewind",
        "flush",
        "backspace",
        "endfile",
    ] {
        let main = format!("program main\n{keyword} (unit=channel())\nend");
        let other = format!("function {keyword}(x)\nend\nfunction channel()\nend");
        let (inv, edges) = graph(&[
            ("Fortran", "io.f90", &main),
            ("Fortran", "other.f90", &other),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 1, "{keyword}: {edges:?}");
        assert_eq!(edges[0].to_id, inv.files[1].symbols[1].id);
    }
}

#[test]
fn fortran_labelled_statements_keep_their_verb_and_line() {
    for (path, indent, gap) in [
        ("free.f90", "", " "),
        ("unpadded.f", "", " "),
        ("column6.f", "      ", "   "),
        ("fixed.f", "      ", "    "),
    ] {
        let source = format!(
            "{indent}program main
10{gap}call foo
20{gap}CALL bar(3)
30{gap}if (ready()) call act(7)
40{gap}write(*,*) value()
50{gap}if (ready()) write(*,*) fill()
60{gap}named: do while (again())
{indent}exit
{indent}end do named
{indent}end"
        );
        let (inv, edges) = graph(&[
            ("Fortran", path, &source),
            (
                "Fortran",
                "others.f90",
                "subroutine foo()
end
subroutine bar(x)
end
subroutine act(x)
end
function ready()
end
function value()
end
function fill()
end
function write(x)
end
function again()
end",
            ),
        ]);
        assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
        let expected = [
            (0, 2),
            (1, 3),
            (3, 4),
            (2, 4),
            (4, 5),
            (3, 6),
            (5, 6),
            (7, 7),
        ];
        assert_eq!(edges.len(), expected.len(), "{path}: {edges:?}");
        for (edge, (index, line)) in edges.iter().zip(expected) {
            assert_eq!(edge.to_id, inv.files[1].symbols[index].id, "{path}");
            assert_eq!(edge.evidence[0].start_line, line, "{path}");
        }
    }
}

#[test]
fn fortran_block_bindings_shadow_only_inside_their_lexical_scope() {
    let (mut inv, _) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
print *, values(1)
outer: BLOCK
    real :: VALUES(width())
    procedure(), pointer :: notify
    print *, values(2)
    call notify()
    block
        use helpers, only: values => lookup
        print *, values(3)
    endblock
    print *, values(4)
end block OUTER
print *, values(5)
call notify()
block; real :: values(10); print *, values(6); end block; print *, values(7)
end",
        ),
        (
            "Fortran",
            "extern.f90",
            "function values(i)
end
integer function width()
end
subroutine notify()
end",
        ),
        (
            "Fortran",
            "helpers.f90",
            "module helpers
contains
function lookup(i)
end
end module",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(inv.files[0].symbols.len(), 1);
    for cached in [false, true] {
        if cached {
            for file in &mut inv.files {
                file.legacy = Some(cached_references(file).unwrap());
            }
        }
        for full in [false, true] {
            let calls = profile_calls(&mut inv, full);
            let expected = [
                (2, 1, 0),
                (4, 1, 1),
                (10, 2, 1),
                (14, 1, 0),
                (15, 1, 2),
                (16, 1, 0),
            ];
            assert_eq!(
                calls.len(),
                expected.len(),
                "cached={cached} full={full}: {calls:?}"
            );
            for (call, (line, file, target)) in calls.iter().zip(expected) {
                assert_eq!(call.from_id, inv.files[0].symbols[0].id);
                assert_eq!(call.to_id, inv.files[file].symbols[target].id);
                assert_eq!(call.evidence[0].start_line, line);
            }
        }
    }
}

#[test]
fn fortran_block_end_matches_the_active_construct() {
    for (text, valid) in [
        ("interface : block; endblock Interface", true),
        ("data: block; end block data", true),
        ("end block", false),
        ("block", false),
        ("one: block; end block two", false),
    ] {
        let source = format!("program main\n{text}\nend");
        let (inv, _) = graph(&[("Fortran", "main.f90", &source)]);
        assert_eq!(inv.failures.is_empty(), valid, "{text}: {:?}", inv.failures);
        assert_eq!(inv.files[0].symbols.len(), 1, "{text}");
    }
}

#[test]
fn fortran_block_types_and_interfaces_do_not_hide_outer_procedures() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "block
type :: item
integer :: n
end type
interface
subroutine work()
end subroutine
end interface
print *, item(1)
call work()
end block
print *, item(2)
call work()
end",
        ),
        (
            "Fortran",
            "extern.f90",
            "function item(i)
end
subroutine work()
end",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(edges.len(), 3, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[0].symbols[3].id);
    assert_eq!(edges[1].to_id, inv.files[1].symbols[0].id);
    assert_eq!(edges[2].to_id, inv.files[1].symbols[1].id);
}

#[test]
fn fortran_common_block_array_declarators_are_not_calls() {
    for statement in [
        "common /store/ values(10), extra(10)",
        "common values(10), extra(10)",
        "common // values(10), /data/ extra(10)",
        "common/store/values(20/2) /data/ extra(10)",
    ] {
        let main = format!("program main\n{statement}\nprint *, values(1), extra(2)\nend");
        let (inv, edges) = graph(&[
            ("Fortran", "main.f90", &main),
            (
                "Fortran",
                "other.f90",
                "function values(i)\nend\nfunction extra(i)\nend",
            ),
        ]);
        assert!(inv.failures.is_empty());
        assert!(edges.is_empty(), "{statement}: {edges:?}");
    }
}

#[test]
fn missing_program_id_name_never_adopts_a_heading() {
    for heading in [
        "AUTHOR.",
        "ENVIRONMENT DIVISION.",
        "PROCEDURE DIVISION.",
        "DATA DIVISION.",
        "WORKING-STORAGE SECTION.",
    ] {
        let source = format!("PROGRAM-ID.\n{heading}");
        let (inv, _) = graph(&[("COBOL", "bad.cbl", &source)]);
        assert!(inv.files[0].symbols.is_empty(), "{heading}");
        assert_eq!(inv.failures.len(), 1, "{heading}");
    }
    let (inv, _) = graph(&[("COBOL", "good.cbl", "PROGRAM-ID.\nVALID-NAME.")]);
    assert!(inv.failures.is_empty());
    assert_eq!(inv.files[0].symbols[0].name, "VALID-NAME");
}

#[test]
fn fixed_form_continuation_joins_names_and_literals() {
    let (inv, edges) = graph(&[
        ("COBOL", "app.cob", "       PROGRAM-ID. AP\n      -    P.\n       PROCEDURE DIVISION.\n       PERFORM FIRST-\n      -    PARA.\n       FIRST-PARA.\n       CALL 'CHE\n      * comment\n      -    'CKER'.\n       END PROGRAM AP\n      -    P."),
        ("COBOL", "worker.cob", "000100 PROGRAM-\n000200-ID. CHECKER."),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let app = &inv.files[0].symbols;
    assert_eq!(app[0].name, "APP");
    assert_eq!(app[0].signature, "PROGRAM-ID. APP.");
    assert_eq!(app[0].end_line, 11);
    assert_eq!(inv.files[1].symbols[0].signature, "PROGRAM-ID. CHECKER.");
    assert_eq!(app[1].name, "FIRST-PARA");
    assert_eq!(edges.len(), 2, "{edges:?}");
    assert_eq!(edges[0].to_id, app[1].id);
    assert_eq!(edges[0].evidence[0].start_line, 4);
    assert_eq!(edges[1].to_id, inv.files[1].symbols[0].id);
    assert_eq!(edges[1].evidence[0].start_line, 7);
}

#[test]
fn slash_initializers_keep_the_array_name() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "unit.f90",
            "program p\ninteger, dimension(4) :: values /1,2,3,4/\nprint *, values(1)\nend",
        ),
        ("Fortran", "other.f90", "integer function values(i)\nend"),
    ]);
    assert!(inv.failures.is_empty());
    assert!(edges.is_empty(), "{edges:?}");
}

#[test]
fn free_form_subtraction_in_column_seven_does_not_truncate_following_calls() {
    for expression in [
        "COMPUTE X = A",
        "       COMPUTE X = A",
        "       COMPUTE X = NUMVAL('3')",
    ] {
        let source = format!(
            "PROGRAM-ID. APP.\nPROCEDURE DIVISION.\n{expression}\n      - B.\n{}CALL 'CHECKER'.",
            " ".repeat(74)
        );
        let (inv, edges) = graph(&[
            ("COBOL", "app.cob", &source),
            ("COBOL", "sub.cob", "PROGRAM-ID. CHECKER."),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].evidence[0].start_line, 5);
        assert_eq!(edges[0].to_id, inv.files[1].symbols[0].id);
    }
}

#[test]
fn fixed_fortran_joins_split_tokens_and_preserves_statement_lines() {
    let (inv, edges) = graph(&[
        ("Fortran", "main.f", "      PROGRAM MA\n     & IN\n      CALL FO\n     &O()\n      CA\n     &LL BAR()\n      CALL\n     &BAZ()\n      X = VAL\nC ignored\n     & UE()\n      CALL REAL\n     &IZE()\n      END"),
        ("Fortran", "tools.f90", "subroutine foo()\nend\nsubroutine fo()\nend\nsubroutine bar()\nend\nsubroutine baz()\nend\nfunction value()\nend\nsubroutine realize()\nend"),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let main = &inv.files[0].symbols[0];
    assert_eq!(main.name, "MAIN");
    assert_eq!(main.signature, "PROGRAM MAIN");
    assert_eq!((main.start_line, main.end_line), (1, 14));
    assert_eq!(edges.len(), 5, "{edges:?}");
    for (edge, (target, line)) in edges.iter().zip([(0, 3), (2, 5), (3, 7), (4, 9), (5, 12)]) {
        assert_eq!(edge.from_id, main.id);
        assert_eq!(edge.to_id, inv.files[1].symbols[target].id);
        assert_eq!(edge.evidence[0].start_line, line);
    }
}

#[test]
fn blank_sequence_cobol_continuations_handle_separate_operands_and_ranges() {
    let (inv, edges) = graph(&[
        ("COBOL", "app.cob", "       PROGRAM-ID. APP.\n       PROCEDURE DIVISION.\n           CALL\n               'CHE\n      * comment\n      -    'CKER'.\n       END PROGRAM APP."),
        ("COBOL", "other.cob", "PROGRAM-ID. CHECKER."),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0].to_id, inv.files[1].symbols[0].id);
    assert_eq!(edges[0].evidence[0].start_line, 3);

    for word in ["THRU", "THROUGH"] {
        let source = format!("       PROGRAM-ID. APP.\n       PROCEDURE DIVISION.\n           PERFORM A {word} FI\n      -    RST.\n       A.\n           CONTINUE.\n       FIRST.\n           EXIT.\n       FI.\n           EXIT.");
        let (inv, edges) = graph(&[("COBOL", "app.cob", &source)]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, target) in edges.iter().zip(&inv.files[0].symbols[1..=2]) {
            assert_eq!(edge.to_id, target.id);
            assert_eq!(edge.evidence[0].start_line, 3);
        }
    }
}

#[test]
fn fixed_cobol_wrapping_preserves_signatures_and_ids() {
    let straight = format!(
        "{:<72}CHG00001\n000200 PROCEDURE DIVISION.\n{:<72}CHG00003\n000400 EXIT.\n000500 END PROGRAM CHECKER.",
        "000100 PROGRAM-ID. CHECKER.", "000300 MAIN-PARA."
    );
    let split = "000100 PROGRAM-\n000110-ID. CHECKER.\n000200 PROCEDURE DIVISION.\n000300 MAIN-\n000310-PARA.\n000400 EXIT.\n000500 END PROGRAM CHECKER.";
    let mut before = Vec::new();
    for (code, end, paragraph) in [(straight.as_str(), 5, 3), (split, 7, 4)] {
        let (inv, _) = graph(&[("COBOL", "app.cob", code)]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = &inv.files[0].symbols;
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].signature, "PROGRAM-ID. CHECKER.");
        assert_eq!(symbols[1].signature, "MAIN-PARA.");
        assert_eq!((symbols[0].start_line, symbols[0].end_line), (1, end));
        assert_eq!(
            (symbols[1].start_line, symbols[1].end_line),
            (paragraph, end - 1)
        );
        let ids = symbols.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        if before.is_empty() {
            before = ids;
        } else {
            assert_eq!(ids, before);
        }
    }
}

fn profile_calls(inv: &mut Inventory, full: bool) -> Vec<Relation> {
    inv.full = full;
    let mut calls = Vec::new();
    crate::edges::resolve(inv, &mut |r| {
        if r.kind == "CALLS" {
            calls.push(r);
        }
    });
    calls
}

#[test]
fn standalone_fortran_array_attributes_keep_actual_bound_and_external_calls() {
    for (declaration, action, width_line) in [
        (
            "ALLOCATABLE :: values(:), grid(:,:)",
            "allocate(values(width()), grid(2,3))",
            4,
        ),
        (
            "pointer values(:), grid(:,:)",
            "allocate(values(width()), grid(2,3))",
            4,
        ),
        ("target :: values(width()), grid(2,3)", "continue", 3),
    ] {
        let source = format!("subroutine run()\nreal :: values, grid\n{declaration}\n{action}\nprint *, values(1), grid(1,2)\nend\nsubroutine other()\nreal :: target\ntarget = values(1)\nend");
        let (mut inv, _) = graph(&[
            ("Fortran", "main.f90", &source),
            (
                "Fortran",
                "external.f90",
                "function values(i)\nend\nfunction grid(i,j)\nend\ninteger function width()\nend",
            ),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            let calls = profile_calls(&mut inv, full);
            assert_eq!(calls.len(), 2, "{declaration} full={full}: {calls:?}");
            assert_eq!(calls[0].from_id, inv.files[0].symbols[0].id);
            assert_eq!(calls[0].to_id, inv.files[1].symbols[2].id);
            assert_eq!(calls[0].evidence[0].start_line, width_line);
            assert_eq!(calls[1].from_id, inv.files[0].symbols[1].id);
            assert_eq!(calls[1].to_id, inv.files[1].symbols[0].id);
            assert_eq!(calls[1].evidence[0].start_line, 9);
        }
    }
}

#[test]
fn standalone_fortran_array_bindings_follow_module_visibility_on_cache_hits() {
    let (mut inv, _) = graph(&[
        ("Fortran", "data.f90", "module data\nreal :: values, hidden\nallocatable values(:), hidden(:)\nprivate :: hidden\nend module"),
        ("Fortran", "main.f90", "program main\nuse data\nallocate(values(10))\nprint *, values(1), hidden(1)\nend"),
        ("Fortran", "external.f90", "function values(i)\nend\nfunction hidden(i)\nend"),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for file in &mut inv.files {
        file.legacy = Some(cached_references(file).unwrap());
    }
    for full in [false, true] {
        let calls = profile_calls(&mut inv, full);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].from_id, inv.files[1].symbols[0].id);
        assert_eq!(calls[0].to_id, inv.files[2].symbols[1].id);
    }
}

#[test]
fn cobol_perform_prefers_its_enclosing_section_before_program_scope() {
    let (mut inv, _) = graph(&[(
        "COBOL",
        "app.cob",
        "PROGRAM-ID. APP.
PROCEDURE DIVISION.
    PERFORM WORK-PARA.
FIRST-SECTION SECTION.
    PERFORM WORK-PARA.
START-PARA.
    PERFORM work-para.
    PERFORM WORK-PARA OF SECOND-SECTION.
    PERFORM ONLY-THERE.
WORK-PARA.
    EXIT.
SECOND-SECTION SECTION.
    PERFORM WORK-PARA.
WORK-PARA.
    EXIT.
ONLY-THERE.
    EXIT.",
    )]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for full in [false, true] {
        let calls = profile_calls(&mut inv, full);
        let symbols = &inv.files[0].symbols;
        assert_eq!(calls.len(), 5, "{calls:?}");
        for (edge, (from, to, line)) in
            calls
                .iter()
                .zip([(1, 3, 5), (2, 3, 7), (2, 5, 8), (2, 6, 9), (4, 5, 13)])
        {
            assert_eq!(edge.from_id, symbols[from].id);
            assert_eq!(edge.to_id, symbols[to].id);
            assert_eq!(edge.evidence[0].start_line, line);
        }
    }
}

#[test]
fn fortran_assignments_to_keyword_names_keep_rhs_calls() {
    let (mut inv, _) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
real :: real, integer(5), dimension
real = compute()
integer(idx()) = compute()
dimension=compute()
end",
        ),
        (
            "Fortran",
            "other.f90",
            "real function compute()\nend\ninteger function idx()\nend",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for full in [false, true] {
        let calls = profile_calls(&mut inv, full);
        assert_eq!(calls.len(), 4, "{calls:?}");
        for (call, (target, line)) in calls.iter().zip([(0, 3), (1, 4), (0, 4), (0, 5)]) {
            assert_eq!(call.to_id, inv.files[1].symbols[target].id);
            assert_eq!(call.evidence[0].start_line, line);
        }
    }
}

#[test]
fn fortran_statement_functions_bind_locally_and_keep_rhs_calls() {
    let (mut inv, _) = graph(&[
        (
            "Fortran",
            "main.f90",
            "program main
implicit none
real :: f, x, y, g, h, transform
external :: transform
F(x) = x*x
g(x, y) = transform(f(x)) + y
h() = g(1.0, 2.0)
print *, f(2.0), g(1.0, 3.0), h()
contains
subroutine other()
real, external :: f
print *, f(3.0)
end subroutine
end program
subroutine sibling()
print *, f(4.0)
end",
        ),
        (
            "Fortran",
            "external.f90",
            "function f(x)\nend\nfunction g(x,y)\nend\nfunction h()\nend\nfunction transform(x)\nend",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for cached in [false, true] {
        if cached {
            for file in &mut inv.files {
                file.legacy = Some(cached_references(file).unwrap());
            }
        }
        for full in [false, true] {
            let calls = profile_calls(&mut inv, full);
            assert_eq!(calls.len(), 3, "{cached} {full}: {calls:?}");
            for (call, (owner, target, line)) in
                calls.iter().zip([(0, 3, 6), (1, 0, 12), (2, 0, 16)])
            {
                assert_eq!(call.from_id, inv.files[0].symbols[owner].id);
                assert_eq!(call.to_id, inv.files[1].symbols[target].id);
                assert_eq!(call.evidence[0].start_line, line);
            }
        }
    }
}

#[test]
fn fortran_statement_function_syntax_stops_at_executable_assignments() {
    let (inv, edges) = graph(&[
        (
            "Fortran",
            "main.f90",
            "subroutine run(i)
integer i
real, target :: values(10)
values(i) = compute()
ptr(i) = compute()
values(index_of()) = compute()
print *, ptr(i)
contains
function ptr(j) result(p)
integer j
real, pointer :: p
p => values(j)
end function
end",
        ),
        (
            "Fortran",
            "other.f90",
            "function values(i)\nend\nfunction compute()\nend\ninteger function index_of()\nend",
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges
        .iter()
        .filter(|edge| edge.kind == "CALLS")
        .map(|edge| {
            (
                edge.evidence[0].detail.as_str(),
                edge.evidence[0].start_line,
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("compute", 4),
            ("ptr", 5),
            ("compute", 5),
            ("index_of", 6),
            ("compute", 6),
            ("ptr", 7)
        ]
    );
}

#[test]
fn fortran_procedure_pointer_shadows_unrelated_external() {
    let (inv, edges) = graph(&[
        ("Fortran", "main.f90", "program main\nprocedure(), pointer :: send, copy\nexternal :: actual\nsend => actual\ncopy => send\ncall send()\ncall copy()\ncall actual()\nend program"),
        ("Fortran", "other.f90", "subroutine send()\nend subroutine\nsubroutine copy()\nend subroutine\nsubroutine actual()\nend subroutine"),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == "CALLS")
        .map(|e| &e.to_id)
        .collect();
    assert_eq!(calls, [&inv.files[1].symbols[2].id]);
}
