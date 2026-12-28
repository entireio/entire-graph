// Copyright 2026 Anthropic PBC
// SPDX-License-Identifier: Apache-2.0
// Modified for embedding in Rattle. The word table lives beside this file.

// antt's grammar for tree-sitter: tokens, brackets and declarations. A term is a flat run of items, since
// operators are grouped only by what is in scope. It reads a file, or one term that another language holds.

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

const words = require("./words.json");

const inClass = (chars) => chars.replace(/[\\\[\]^-]/g, "\\$&");
const NAME_CHAR = `[^\\s${inClass(words.delimiters)}]`;
const NAME_START = `[^\\s?${inClass(words.delimiters)}]`;
const ESCAPE = `«${NAME_CHAR}+»`;
// Only `◌` continues a name after an escape.
const SEGMENT = `(${NAME_CHAR}|${ESCAPE}◌)*(${NAME_CHAR}|${ESCAPE}◌?)`;
const digits = (d) => `[${d}]+(_[${d}]+)*`;

const MARKS = words.marks.filter((it) => words.keywords.includes(it));
const FIXITIES = ["infix", "infixl", "infixr"];
// The words that begin a declaration and no term.
const HEADS = [
  "data",
  "module",
  "mutual",
  "use",
  "mod",
  "open",
  "unfolding",
  "ruleset",
  ...FIXITIES,
  ...MARKS,
];
const IN_TERMS = words.keywords.filter(
  (it) => it !== "where" && !HEADS.includes(it),
);

module.exports = grammar({
  name: "antt",

  extras: ($) => [/\s/, $.comment, $.block_comment],

  // The order is that of `enum Token` in src/scanner.c.
  externals: ($) => [
    $._block_open,
    $._separator,
    $._block_close,
    $._instance,
    $._pattern,
    $._from,
    $.block_comment,
    $._error_sentinel,
  ],

  word: ($) => $.name,

  reserved: {
    // (`..` is made of delimiters, so no name is spelled like it)
    global: (_) => [
      ...words.keywords,
      ...words.sorts,
      ...words.signs.filter((it) => it !== ".."),
    ],
  },

  conflicts: ($) => [
    [$.signature, $._item],
    [$.record_declaration, $._item],
  ],

  rules: {
    source_file: ($) => optional($._declarations),

    _declarations: ($) =>
      seq($._declaration, repeat(seq($._separator, $._declaration))),

    block: ($) => seq($._block_open, $._declarations, $._block_close),

    _where: ($) => seq(keyword($, "where"), optional(field("body", $.block))),

    _declaration: ($) =>
      choice(
        $.use_declaration,
        $.mod_declaration,
        $.open_declaration,
        $.data_declaration,
        $.record_declaration,
        $.module_declaration,
        $.mutual_declaration,
        $.fixity_declaration,
        $.unfolding_declaration,
        $.ruleset_declaration,
        $.signature,
        $.clause,
      ),

    _marks: ($) =>
      repeat1(
        choice(
          keyword($, ...MARKS),
          alias($._instance, $.keyword),
          alias($._pattern, $.keyword),
        ),
      ),

    use_declaration: ($) =>
      seq(
        optional($._marks),
        choice(keyword($, "use"), alias($._from, $.keyword)),
        $._rest,
      ),

    mod_declaration: ($) =>
      seq(
        optional($._marks),
        keyword($, "mod"),
        choice(field("name", $.name), alias("_", $.sign)),
        optional(seq(optional($._rest), $._where)),
      ),

    open_declaration: ($) =>
      seq(optional($._marks), keyword($, "open"), $._rest),

    data_declaration: ($) => headed($, "data"),

    record_declaration: ($) => prec.dynamic(1, headed($, "record")),

    module_declaration: ($) =>
      seq(
        optional($._marks),
        keyword($, "module"),
        choice(
          seq(
            choice(field("name", $.name), alias("_", $.sign)),
            optional($._rest),
            $._where,
          ),
          seq(
            choice($.braces, $.parentheses, $.instance_braces, $.brackets),
            optional($._rest),
          ),
        ),
      ),

    mutual_declaration: ($) =>
      seq(
        optional($._marks),
        keyword($, "mutual"),
        optional(field("body", $.block)),
      ),

    fixity_declaration: ($) => seq(keyword($, ...FIXITIES), $._rest),

    unfolding_declaration: ($) =>
      seq(optional($._marks), keyword($, "unfolding"), $._rest),

    ruleset_declaration: ($) =>
      seq(
        optional($._marks),
        keyword($, "ruleset"),
        field("name", $.name),
        $._rest,
      ),

    // A definition's, a constructor's or a field's.
    signature: ($) =>
      prec.dynamic(
        1,
        seq(
          optional($._marks),
          repeat1(field("name", choice($.name, $.numeral))),
          optional(seq(keyword($, "as"), field("alias", $.name))),
          optional(field("levels", $.braces)),
          alias(":", $.sign),
          field("type", alias($._rest, $.term)),
        ),
      ),

    // An equation of a definition, or a term by itself.
    clause: ($) => seq($._item, optional($._rest), optional($._where)),

    _rest: ($) => repeat1($._any_item),

    _any_item: ($) => choice($._item, keyword($, ...HEADS)),

    _item: ($) =>
      choice(
        keyword($, ...IN_TERMS),
        alias(choice(...words.sorts), $.sort),
        alias(
          choice(...words.signs.filter((it) => !"[]".includes(it))),
          $.sign,
        ),
        $.name,
        $.qualified_name,
        $.projection,
        $.numeral,
        $.byte,
        $.text,
        $.hole,
        $.parentheses,
        $.braces,
        $.brackets,
        $.instance_braces,
        $.hole_braces,
        $.group,
        ".",
        ",",
        ";",
      ),

    parentheses: ($) => seq("(", repeat($._any_item), ")"),
    braces: ($) => seq("{", repeat($._any_item), "}"),
    brackets: ($) => seq("[", repeat($._any_item), "]"),
    instance_braces: ($) => seq("⦃", repeat($._any_item), "⦄"),
    // In `{!a!}` the `!` is read with the name.
    hole_braces: ($) => seq("{!", repeat($._any_item), choice("!}", "}")),

    // The braces of `a.b.{c, d}`. In `a.{!}` they hold the name `!`.
    group: ($) =>
      prec(
        1,
        seq(".", token.immediate(prec(1, "{")), repeat($._any_item), "}"),
      ),

    qualified_name: ($) =>
      prec.right(
        1,
        seq(
          field(
            "head",
            choice(
              $.name,
              keyword($, "package"),
              alias(
                choice(...words.keywords.filter((it) => it !== "package")),
                $.name,
              ),
            ),
          ),
          repeat1(alias($._next_segment, $.projection)),
        ),
      ),

    _next_segment: (_) => token.immediate(prec(1, new RegExp(`\\.${SEGMENT}`))),

    projection: (_) => new RegExp(`\\.${SEGMENT}`),

    comment: (_) => token(prec(1, /--.*/)),

    numeral: (_) =>
      new RegExp(
        `0x${digits("0-9a-fA-F")}|0o${digits("0-7")}|0b${digits("01")}|${digits("0-9")}`,
      ),

    byte: (_) => /b'(\\x[0-9a-fA-F]{2}|\\[\\"'nrt0]|[ -&(-\[\]-~])'/,

    text: (_) => /"([^"\\\n]|\\.)*"/,

    hole: (_) => new RegExp(`\\?${NAME_CHAR}*`),

    name: (_) =>
      new RegExp(`(${NAME_START}|${ESCAPE}◌)(${SEGMENT})?|${ESCAPE}`),
  },
});

/**
 * @param {GrammarSymbols<string>} $
 * @param {...string} spellings
 */
function keyword($, ...spellings) {
  return alias(
    spellings.length > 1 ? choice(...spellings) : spellings[0],
    $.keyword,
  );
}

/**
 * @param {GrammarSymbols<string>} $
 * @param {string} head
 */
function headed($, head) {
  return seq(
    optional($._marks),
    keyword($, head),
    field("name", $.name),
    optional($._rest),
    $._where,
  );
}
