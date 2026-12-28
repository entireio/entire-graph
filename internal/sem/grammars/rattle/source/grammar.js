/**
 * @file Rattle grammar for tree-sitter (experimental), built on tree-sitter-rust v0.24.2 (MIT).
 * @license MIT
 *
 * Every Rattle-only form is added on top of the Rust grammar with grammar(base, {...}); the Rust
 * grammar file in vendor/tree-sitter-rust/ is an unmodified copy of upstream's v0.24.2 grammar.js.
 * The language rules were learned from Rattle's syntax specification (Apache-2.0); the file each
 * form was learned from is named below (paths inside the Rattle repository). No text or code of
 * the Rattle repository is included here.
 * The text inside the braces of a contract or ghost form is AnTT and is NOT parsed: the
 * external scanner returns it as one opaque `antt_text` token (balanced braces, AnTT comments,
 * strings, escaped names and byte literals honoured, as in Rattle's specs/AnttText.antt).
 *
 * Forms, and where each was learned:
 *  - clauses `requires|ensures|always|canceled|panics_only_if|spec|total_if [*] [name] {antt}`,
 *    `ghost name: {antt}`, `for "target" {antt}`:
 *      rattle/third_party/rust/compiler/syntax/specs/Grammar/Expressions.antt (clause, clauses)
 *      rattle/compiler/syntax/specs/Internal/Tests.antt (at_clause, at_clause_word)
 *  - fn: generics, params, -> type, predicates, clauses, body or `;`:
 *      rattle/compiler/syntax/specs/Grammar/Items.antt (function)
 *  - `ghost {antt};` (ghost_use) and `ghost name [: {antt}] [= {antt}];` (ghost_item):
 *      Items.antt (declaration); `ghost name: {antt}` struct field: Items.antt (named_field)
 *  - `<level l>`: Items.antt (generic, at_level); `logic l` and `l >= m` predicates, and a where
 *      list that may start with `logic` without `where`: Items.antt (predicate, predicates)
 *  - closures and async blocks with clauses: Expressions.antt (closure, keyword_expr)
 *  - `prove! {antt}`: Expressions.antt (prove)
 *  - `final` modifier: Items.antt (modifiers)
 *  - level arguments on Fn-trait sugar and fn pointer types, `Fn<m>(u8)`, `fn<m>(u8)`:
 *      Types.antt (segment: level_fn_segment; any_type: fn_type with angle_arguments)
 *  - any type on the left of a where predicate, `fn(u8) -> u8: Bound`, `(): Bound`:
 *      Items.antt (predicate: bounded · type · ":" · bounds)
 *  - pinned bindings `let pin mut x`, `ref pin const x`, `(pin x: T)`:
 *      Patterns.antt (any_alternative: binding · flag "ref" · access · name; field_pat),
 *      Words.antt (at_pin, access)
 *  - numbered fields in a struct pattern `S { 0: a, 1: b }`: Patterns.antt (field_pat)
 *  - `derive()` rules in `macro_rules!`: rattle/docs/MACROS.md (A derive's helper attributes),
 *      Items.antt (macro_rules: the rules stay a token group)
 *  - visibility on an impl `pub impl T for U as Name`: Items.antt (declaration: modifiers)
 *  - negative literal as a generic argument `f::<-3>()`: Types.antt (argument)
 *  - `do { } finally { }`: rattle/third_party/rust/compiler/syntax/specs/Grammar/Expressions.antt
 *      (any_block_like: do_finally)
 *  - a range with no start written `..=x`: the same Expressions.antt (range)
 */

// Same values as tree-sitter-rust's own PREC table (vendor/tree-sitter-rust/grammar.js).
const PREC = { call: 15, range: 1 };

const rust = require('./vendor/tree-sitter-rust/grammar.js');

// requires/ensures are Rattle keywords; the other clause words are contextual (external scanner).

function sepBy1(sep, rule) {
  return seq(rule, repeat(seq(sep, rule)));
}
function sepBy(sep, rule) {
  return optional(sepBy1(sep, rule));
}

module.exports = grammar(rust, {
  name: 'rattle',

  externals: ($, previous) => previous.concat([
    $.antt_text, $._pin_kw, $._safe_kw, $._asm_kw,
    $._always_kw, $._canceled_kw, $._panics_only_if_kw, $._spec_kw, $._total_if_kw, $._logic_kw, $._level_kw,
    $._derive_kw, $._do_kw, $._finally_kw,
    // returned by the scanner for a contract or ghost text that does not close; no rule uses it,
    // so it always ends up inside an ERROR node (see scan_antt_text in src/scanner.c)
    $.antt_text_unclosed,
  ]),

  conflicts: ($, previous) => previous.concat([
  ]),

  rules: {
    // ---- contracts -------------------------------------------------------------------------
    clause_kind: $ => choice(
      'requires',
      'ensures',
      alias($._always_kw, 'always'),
      alias($._canceled_kw, 'canceled'),
      alias($._panics_only_if_kw, 'panics_only_if'),
      alias($._spec_kw, 'spec'),
      alias($._total_if_kw, 'total_if'),
    ),

    contract_clause: $ => choice(
      seq(
        field('kind', $.clause_kind),
        optional(field('all', '*')),
        optional(field('name', $.identifier)),
        field('body', $.antt_text),
      ),
      seq(
        field('kind', alias('ghost', $.clause_kind)),
        field('name', $.identifier),
        ':',
        field('body', $.antt_text),
      ),
      seq(
        field('kind', alias('for', $.clause_kind)),
        field('name', $.string_literal),
        field('body', $.antt_text),
      ),
    ),

    function_item: $ => seq(
      optional($.visibility_modifier),
      optional($.function_modifiers),
      'fn',
      field('name', choice($.identifier, $.metavariable)),
      field('type_parameters', optional($.type_parameters)),
      field('parameters', $.parameters),
      optional(seq('->', field('return_type', $._type))),
      optional($.where_clause),
      repeat(field('contract', $.contract_clause)),
      field('body', $.block),
    ),

    function_signature_item: $ => seq(
      optional($.visibility_modifier),
      optional($.function_modifiers),
      'fn',
      field('name', choice($.identifier, $.metavariable)),
      field('type_parameters', optional($.type_parameters)),
      field('parameters', $.parameters),
      optional(seq('->', field('return_type', $._type))),
      optional($.where_clause),
      repeat(field('contract', $.contract_clause)),
      ';',
    ),

    function_modifiers: ($, previous) => repeat1(choice(
      'async',
      'default',
      'const',
      'unsafe',
      'final',
      alias($._safe_kw, 'safe'),
      alias($._asm_kw, 'asm'),
      $.extern_modifier,
    )),

    closure_expression: $ => prec(-1, seq(
      optional('static'),
      optional('async'),
      optional('move'),
      field('parameters', $.closure_parameters),
      choice(
        seq(
          optional(seq('->', field('return_type', $._type))),
          repeat(field('contract', $.contract_clause)),
          field('body', $.block),
        ),
        field('body', choice($._expression, '_')),
      ),
    )),

    async_block: $ => seq(
      'async',
      optional('move'),
      repeat(field('contract', $.contract_clause)),
      $.block,
    ),

    // ---- ghost items ---------------------------------------------------------------------
    _declaration_statement: ($, previous) => choice(
      previous,
      $.ghost_block,
      $.ghost_member,
    ),

    ghost_block: $ => seq(
      optional($.visibility_modifier),
      'ghost',
      field('body', $.antt_text),
      ';',
    ),

    ghost_member: $ => seq(
      optional($.visibility_modifier),
      'ghost',
      field('name', $.identifier),
      optional(seq(':', field('type', $.antt_text))),
      optional(seq('=', field('value', $.antt_text))),
      ';',
    ),

    field_declaration_list: $ => seq(
      '{',
      sepBy(',', seq(repeat($.attribute_item), choice($.field_declaration, $.ghost_field))),
      optional(','),
      '}',
    ),

    ghost_field: $ => seq(
      optional($.visibility_modifier),
      'ghost',
      field('name', $._field_identifier),
      ':',
      field('type', $.antt_text),
    ),

    // ---- levels ---------------------------------------------------------------------------
    type_parameters: $ => prec(1, seq(
      '<',
      sepBy1(',', seq(
        repeat($.attribute_item),
        choice(
          $.metavariable,
          $.type_parameter,
          $.lifetime_parameter,
          $.const_parameter,
          $.level_parameter,
        ),
      )),
      optional(','),
      '>',
    )),

    level_parameter: $ => seq(alias($._level_kw, 'level'), field('name', $.identifier)),

    logic_clause: $ => seq(alias($._logic_kw, 'logic'), field('level', $.identifier)),

    level_bound: $ => seq(
      field('left', $.identifier),
      '>=',
      field('right', $._level_expression),
    ),

    _level_expression: $ => choice(
      $.identifier,
      $.integer_literal,
      $.block,
      alias($.level_call, $.call_expression),
      alias($.level_sum, $.binary_expression),
    ),

    level_call: $ => seq(field('function', $.identifier), field('arguments', $.arguments)),

    level_sum: $ => prec.left(seq($._level_expression, '+', $._level_expression)),

    where_clause: $ => prec.right(choice(
      seq(
        'where',
        optional(seq(
          sepBy1(',', choice($.where_predicate, $.logic_clause, $.level_bound)),
          optional(','),
        )),
      ),
      seq(
        $.logic_clause,
        optional(seq(',', sepBy1(',', choice($.where_predicate, $.logic_clause, $.level_bound)))),
        optional(','),
      ),
    )),

    // ---- pin access (Grammar/Words.antt access, borrow_access; Items.antt fields) -------------
    pin_access: $ => prec(1, seq(alias($._pin_kw, 'pin'), choice('const', $.mutable_specifier))),

    self_parameter: $ => seq(
      optional('&'),
      optional($.lifetime),
      optional(choice($.mutable_specifier, $.pin_access, alias($._pin_kw, $.pin))),
      $.self,
    ),

    reference_type: $ => seq(
      '&',
      optional($.lifetime),
      optional(choice($.mutable_specifier, $.pin_access)),
      field('type', $._type),
    ),

    reference_expression: $ => prec(12, seq(
      '&',
      choice(
        seq('raw', choice('const', $.mutable_specifier)),
        optional(choice($.mutable_specifier, $.pin_access)),
      ),
      field('value', $._expression),
    )),

    field_declaration: $ => seq(
      optional($.visibility_modifier),
      optional(alias($._pin_kw, $.pin)),
      field('name', $._field_identifier),
      ':',
      field('type', $._type),
    ),

    ordered_field_declaration_list: $ => seq(
      '(',
      sepBy(',', seq(
        repeat($.attribute_item),
        optional($.visibility_modifier),
        optional(alias($._pin_kw, $.pin)),
        field('type', $._type),
      )),
      optional(','),
      ')',
    ),

    // ---- struct S<..> where ..; (Items.antt struct) ----------------------------------------
    struct_item: $ => seq(
      optional($.visibility_modifier),
      'struct',
      field('name', $._type_identifier),
      field('type_parameters', optional($.type_parameters)),
      choice(
        seq(
          optional($.where_clause),
          field('body', $.field_declaration_list),
        ),
        seq(
          field('body', $.ordered_field_declaration_list),
          optional($.where_clause),
          ';',
        ),
        seq($.where_clause, ';'),
        ';',
      ),
    ),

    // ---- AnTT symbols inside macro token trees (docs/MACROS.md: rules may write clauses) -----
    _non_special_token: ($, previous) => choice(
      previous,
      alias(/[^\x00-\x7F\p{L}\p{N}\p{M}\p{Pc}\s]/, $.antt_symbol),
    ),

    // ---- pub type X; / pub type X: Bound; at item level (Items.antt declaration "type") ------
    associated_type: $ => seq(
      optional($.visibility_modifier),
      'type',
      field('name', $._type_identifier),
      field('type_parameters', optional($.type_parameters)),
      field('bounds', optional($.trait_bounds)),
      optional($.where_clause),
      ';',
    ),

    // ---- prove! ---------------------------------------------------------------------------
    _expression_except_range: ($, previous) => choice(previous, $.prove_expression),

    prove_expression: $ => seq('prove!', field('body', $.antt_text)),

    // ---- level arguments: `F: Fn<m>(u8) -> u8`, `fn<m>(u8)` (Types.antt) ---------------------
    function_type: $ => seq(
      optional($.for_lifetimes),
      prec(PREC.call, seq(
        choice(
          seq(
            field('trait', choice(
              $._type_identifier,
              $.scoped_type_identifier,
            )),
            optional(field('levels', $.type_arguments)),
          ),
          seq(
            optional($.function_modifiers),
            'fn',
            optional(field('levels', $.type_arguments)),
          ),
        ),
        field('parameters', $.parameters),
      )),
      optional(seq('->', field('return_type', $._type))),
    ),

    // ---- any type left of a where predicate: `fn(u8) -> u8: Bound`, `(): Bound` (Items.antt) --
    where_predicate: ($, previous) => seq(
      field('left', choice(
        previous.members[0].content,  // the Rust rule's own list of left-hand forms
        $.function_type,
        $.unit_type,
      )),
      field('bounds', $.trait_bounds),
    ),

    // ---- negative literal as a generic argument: `offset::<-3>()` (Types.antt argument) -------
    type_arguments: $ => seq(
      token(prec(1, '<')),
      sepBy1(',', seq(
        choice(
          $._type,
          $.type_binding,
          $.lifetime,
          $._literal,
          $.negative_literal,
          $.block,
        ),
        optional($.trait_bounds),
      )),
      optional(','),
      '>',
    ),

    // ---- pinned bindings: `let pin mut x`, `ref pin const x`, `(pin x: T)` (Patterns.antt) ----
    _pattern: ($, previous) => choice(previous, $.pin_pattern),

    pin_pattern: $ => prec(-1, seq(
      choice($.pin_access, alias($._pin_kw, $.pin)),
      $._pattern,
    )),

    // numbered fields `S { 0: a }` and pinned shorthand fields (Patterns.antt field_pat)
    field_pattern: $ => seq(
      optional('ref'),
      optional(choice($.mutable_specifier, $.pin_access, alias($._pin_kw, $.pin))),
      choice(
        field('name', alias($.identifier, $.shorthand_field_identifier)),
        seq(
          field('name', choice($._field_identifier, $.integer_literal)),
          ':',
          field('pattern', $._pattern),
        ),
      ),
    ),

    // ---- `derive()` rules of a derive macro (docs/MACROS.md) ---------------------------------
    macro_rule: $ => seq(
      optional(seq(field('kind', alias($._derive_kw, 'derive')), '(', ')')),
      field('left', $.token_tree_pattern),
      '=>',
      field('right', $.token_tree),
    ),

    // ---- named impls `impl Trait for T as Name { }` (Items.antt impl), with a visibility
    //      `pub impl ...` (Items.antt declaration: modifiers) -----------------------------------
    impl_item: $ => seq(
      optional($.visibility_modifier),
      optional('unsafe'),
      'impl',
      field('type_parameters', optional($.type_parameters)),
      optional(seq(
        optional('!'),
        field('trait', choice(
          $._type_identifier,
          $.scoped_type_identifier,
          $.generic_type,
        )),
        'for',
      )),
      field('type', $._type),
      optional(seq('as', field('name', $.identifier))),
      optional($.where_clause),
      choice(field('body', $.declaration_list), ';'),
    ),

    // ---- `do { } finally { }` (third_party/rust/.../Expressions.antt any_block_like) -----------
    _expression_ending_with_block: ($, previous) => choice(previous, $.do_finally_expression),

    do_finally_expression: $ => seq(
      alias($._do_kw, 'do'),
      field('body', $.block),
      alias($._finally_kw, 'finally'),
      field('finally', $.block),
    ),

    // ---- a range with no start, `..=x` -------------------------------------------------------
    range_expression: $ => prec.left(PREC.range, choice(
      seq($._expression, choice('..', '...', '..='), $._expression),
      seq($._expression, '..'),
      seq(choice('..', '..='), $._expression),
      '..',
    )),
    // ---- `pub unsafe extern "C" {}` (Items.antt declaration: modifiers) ----------------------
    foreign_mod_item: $ => seq(
      optional($.visibility_modifier),
      optional('unsafe'),
      $.extern_modifier,
      choice(
        ';',
        field('body', $.declaration_list),
      ),
    ),

    // ---- a `for<'a>` bound after a `+`: `impl A + for<'a> B<'a>` (Types.antt bounds) ------------
    bounded_type: $ => prec.left(-1, seq(
      choice($.lifetime, $._type, $.use_bounds),
      '+',
      choice($.lifetime, $._type, $.use_bounds, $.higher_ranked_trait_bound),
    )),
  },
});
