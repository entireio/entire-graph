#include "bridge.h"
#include "api.h"
#include <stdlib.h>
#include <string.h>

const TSLanguage *tree_sitter_c(void);
const TSLanguage *tree_sitter_go(void);
const TSLanguage *tree_sitter_typescript(void);
const TSLanguage *tree_sitter_tsx(void);

enum {
    FUNCTION = 1, METHOD, TYPE, CALL, QUALIFIED_CALL, IMPORT,
    C_FUNCTION, C_TYPEDEF, C_TAG, TS_VARIABLE, TS_IMPORT
};

// Index the grammar once per worker. Tree-sitter's ERROR symbol is outside
// the language table, so always bounds-check symbol IDs during traversal.
typedef struct {
    const TSLanguage *language;
    uint32_t size;
    uint8_t *actions;
} Grammar;

struct SpikeParser {
    TSParser *parser;
    Grammar grammars[4];
    SpikeSpan *spans;
    uint32_t count, capacity;
};

static const struct { const char *name; uint8_t action; } captures[] = {
    {"function_definition", C_FUNCTION}, {"type_definition", C_TYPEDEF},
    {"struct_specifier", C_TAG}, {"enum_specifier", C_TAG}, {"union_specifier", C_TAG},
    {"preproc_include", IMPORT}, {"import_spec", IMPORT},
    {"function_declaration", FUNCTION}, {"generator_function_declaration", FUNCTION},
    {"method_declaration", METHOD}, {"method_definition", METHOD},
    {"type_spec", TYPE}, {"type_alias", TYPE}, {"class_declaration", TYPE},
    {"abstract_class_declaration", TYPE}, {"interface_declaration", TYPE},
    {"type_alias_declaration", TYPE}, {"enum_declaration", TYPE},
    {"variable_declarator", TS_VARIABLE}, {"call_expression", CALL},
    {"import_statement", TS_IMPORT}, {"export_statement", TS_IMPORT}
};

SpikeParser *spike_new(void) {
    SpikeParser *p = calloc(1, sizeof(*p));
    if (!p) return NULL;
    p->parser = ts_parser_new();
    const TSLanguage *languages[] = {tree_sitter_c(), tree_sitter_go(),
                                     tree_sitter_typescript(), tree_sitter_tsx()};
    for (size_t i = 0; i < 4; i++) {
        Grammar *g = &p->grammars[i];
        g->language = languages[i];
        g->size = ts_language_symbol_count(g->language);
        g->actions = calloc(g->size, sizeof(*g->actions));
        if (!g->actions) {
            spike_free(p);
            return NULL;
        }
        for (size_t j = 0; j < sizeof(captures)/sizeof(*captures); j++) {
            const char *name = captures[j].name;
            TSSymbol id = ts_language_symbol_for_name(g->language, name, strlen(name), true);
            if (id && id < g->size) g->actions[id] = captures[j].action;
        }
    }
    return p;
}

void spike_free(SpikeParser *p) {
    if (!p) return;
    ts_parser_delete(p->parser);
    for (size_t i = 0; i < 4; i++) free(p->grammars[i].actions);
    free(p->spans);
    free(p);
}

#define FIELD(node, field) ts_node_child_by_field_name(node, field, sizeof(field) - 1)

static bool is(TSNode n, const char *type) {
    return !ts_node_is_null(n) && strcmp(ts_node_type(n), type) == 0;
}

static TSNode declarator_name(TSNode n) {
    while (!ts_node_is_null(n) && !is(n, "identifier") && !is(n, "type_identifier")) {
        // C uses field-less parentheses around nested pointer declarators.
        if (is(n, "parenthesized_declarator") || is(n, "attributed_declarator"))
            n = ts_node_named_child(n, 0);
        else
            n = FIELD(n, "declarator");
    }
    return n;
}

static bool append(SpikeParser *p, uint32_t kind, TSNode node, TSNode name) {
    if (ts_node_is_null(name) || ts_node_start_byte(name) >= ts_node_end_byte(name))
        return true;
    if (p->count == p->capacity) {
        size_t next = p->capacity ? (size_t)p->capacity * 2 : 128;
        if (next > UINT32_MAX || next > SIZE_MAX / sizeof(*p->spans)) return false;
        SpikeSpan *more = realloc(p->spans, next * sizeof(*p->spans));
        if (!more) return false;
        p->capacity = (uint32_t)next;
        p->spans = more;
    }
    p->spans[p->count++] = (SpikeSpan){kind, ts_node_start_byte(node), ts_node_end_byte(node),
                                      ts_node_start_byte(name), ts_node_end_byte(name)};
    return true;
}

static bool capture(SpikeParser *p, uint8_t action, TSNode n) {
    switch (action) {
    case C_FUNCTION:
        return append(p, FUNCTION, n, declarator_name(FIELD(n, "declarator")));
    case C_TYPEDEF: {
        // One typedef may expose several names, e.g. typedef int A, *B.
        uint32_t children = ts_node_child_count(n);
        for (uint32_t i = 0; i < children; ++i) {
            const char *field = ts_node_field_name_for_child(n, i);
            if (field && !strcmp(field, "declarator") &&
                !append(p, TYPE, n, declarator_name(ts_node_child(n, i)))) return false;
        }
        return true;
    }
    case C_TAG:
        if (ts_node_is_null(FIELD(n, "body"))) return true;
        return append(p, TYPE, n, FIELD(n, "name"));
    case TS_VARIABLE: {
        TSNode value = FIELD(n, "value");
        if (!is(value, "arrow_function") && !is(value, "function_expression") &&
            !is(value, "generator_function")) return true;
        TSNode name = FIELD(n, "name");
        return !is(name, "identifier") || append(p, FUNCTION, n, name);
    }
    case CALL: {
        TSNode callee = FIELD(n, "function");
        if (is(callee, "identifier")) return append(p, CALL, n, callee);
        TSNode property;
        if (is(callee, "member_expression")) property = FIELD(callee, "property");
        else if (is(callee, "selector_expression") || is(callee, "field_expression"))
            property = FIELD(callee, "field");
        else return true; // Indirect call.
        return append(p, QUALIFIED_CALL, n, property);
    }
    case IMPORT:
        return append(p, IMPORT, n, FIELD(n, "path"));
    case TS_IMPORT:
        return append(p, IMPORT, n, FIELD(n, "source"));
    case METHOD: {
        TSNode name = FIELD(n, "name");
        return is(name, "computed_property_name") || append(p, METHOD, n, name);
    }
    default:
        return append(p, action, n, FIELD(n, "name"));
    }
}

static bool walk(SpikeParser *p, const Grammar *g, TSTreeCursor *cursor) {
    for (;;) {
        TSNode n = ts_tree_cursor_current_node(cursor);
        TSSymbol id = ts_node_symbol(n);
        if (id < g->size && g->actions[id] && !capture(p, g->actions[id], n)) return false;
        if (ts_tree_cursor_goto_first_child(cursor)) continue;
        while (!ts_tree_cursor_goto_next_sibling(cursor))
            if (!ts_tree_cursor_goto_parent(cursor)) return true;
    }
}

int spike_parse(SpikeParser *p, uint32_t lang, const uint8_t *data,
                uint32_t len, const SpikeSpan **out, uint32_t *count) {
    if (!p || lang < 1 || lang > 4 || (!data && len) || !out || !count) return -1;
    const Grammar *g = &p->grammars[lang - 1];
    if (ts_parser_language(p->parser) != g->language &&
        !ts_parser_set_language(p->parser, g->language)) return -1;

    p->count = 0;
    TSTree *tree = ts_parser_parse_string(p->parser, NULL, len ? (const char *)data : "", len);
    if (!tree) {
        ts_parser_reset(p->parser);
        return -1;
    }
    TSNode root = ts_tree_root_node(tree);
    int status = ts_node_has_error(root) ? 1 : 0;
    TSTreeCursor cursor = ts_tree_cursor_new(root);
    bool ok = walk(p, g, &cursor);
    ts_tree_cursor_delete(&cursor);
    ts_tree_delete(tree);
    if (!ok) return -1;
    *out = p->spans;
    *count = p->count;
    return status;
}
