// Gives the complete syntax tree of a command as one list of bytes, 2026-12-30.
#include <stdint.h>
#include <string.h>
#include <tree_sitter/api.h>

const TSLanguage *tree_sitter_bash(void);
const TSLanguage *tree_sitter_powershell(void);

typedef struct { uint8_t *out; size_t cap, len; } Buf;

static void put(Buf *b, const void *p, size_t n) {
    if (b->len + n <= b->cap) memcpy(b->out + b->len, p, n);
    b->len += n;
}

// For each node, before its children: named (1 byte), start, end, number of children (4 bytes each), length of the name (1 byte), name.
static void write_node(Buf *b, TSNode n) {
    uint8_t named = ts_node_is_named(n);
    uint32_t at[3] = { ts_node_start_byte(n), ts_node_end_byte(n), ts_node_child_count(n) };
    const char *kind = ts_node_type(n);
    size_t len = strlen(kind);
    uint8_t short_len = len > 255 ? 255 : (uint8_t)len;
    put(b, &named, 1);
    put(b, at, sizeof at);
    put(b, &short_len, 1);
    put(b, kind, short_len);
}

// Returns the number of bytes. When that is more than `cap`, the list is not complete. 0 means that there is no tree.
// The first byte says if the text has an error.
uint64_t a_syntax_tree(int32_t powershell, const uint8_t *text, size_t len, uint8_t *out, size_t cap) {
    TSParser *p = ts_parser_new();
    Buf b = { out, cap, 0 };
    TSTree *t = NULL;
    if (ts_parser_set_language(p, powershell ? tree_sitter_powershell() : tree_sitter_bash()))
        t = ts_parser_parse_string(p, NULL, (const char *)text, (uint32_t)len);
    if (t) {
        TSNode root = ts_tree_root_node(t);
        uint8_t bad = ts_node_has_error(root);
        put(&b, &bad, 1);
        // A cursor and no recursion, so that a very deep command cannot use up the stack.
        TSTreeCursor c = ts_tree_cursor_new(root);
        for (int more = 1; more;) {
            write_node(&b, ts_tree_cursor_current_node(&c));
            if (ts_tree_cursor_goto_first_child(&c)) continue;
            while (!ts_tree_cursor_goto_next_sibling(&c))
                if (!ts_tree_cursor_goto_parent(&c)) { more = 0; break; }
        }
        ts_tree_cursor_delete(&c);
        ts_tree_delete(t);
    }
    ts_parser_delete(p);
    return b.len;
}
