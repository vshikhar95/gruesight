/* SPDX-License-Identifier: Apache-2.0 */
/* gruesight.h - single-header C kit for gruesight/1 adapters (stb style).
 *
 *   In exactly one .c file:   #define GRUESIGHT_IMPLEMENTATION
 *                             #include "gruesight.h"
 *   Everywhere else just include it.  C99, libc + POSIX unistd/fcntl only.  Not thread-safe.
 *
 * What you get (see sdk/c/README.md):
 *   - gs_w      JSON writer that follows the protocol's encoding rules (ints stay ints, [] and {} when empty)
 *   - gs_val    strict request parser (a small DOM) with gs_get / gs_as_* accessors
 *   - gs_run    the stdio loop: one JSON line in, one out, flush every line, quit -> {} -> return 0
 *   - gs_protect_stdout   keeps the game's printf/puts/SDL logging out of the protocol pipe
 *   - gs_dump   canonical "key=value\n" dump, FNV-1a 64 hash; the same text serves state_hash and state_dump
 *   - gs_lines  perception lines with provenance (text is always their join, as the core requires)
 *
 * Licence: same as the gruesight repository.
 */
#ifndef GRUESIGHT_H
#define GRUESIGHT_H

#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- growable buffer ---------------------------------------------------------------------- */
typedef struct gs_buf { char *buf; size_t len, cap; int oom; } gs_buf; /* buf is always NUL-terminated once used */
void gs_buf_free(gs_buf *b);
void gs_buf_add(gs_buf *b, const void *s, size_t n);
void gs_buf_printf(gs_buf *b, const char *fmt, ...);

/* ---- JSON writer ---------------------------------------------------------------------------
 * Commas and colons are inserted for you. Inside an object call gs_w_key first, then one value.
 * Integers: gs_w_int only (never "30.0"). Doubles: gs_w_num writes %.17g (NaN/inf become null).
 * Strings: escaped; valid UTF-8 passes through; invalid bytes become U+FFFD. */
#define GS_MAX_DEPTH 64
typedef struct gs_w {
    gs_buf b;
    int depth, after_key;
    unsigned char has[GS_MAX_DEPTH]; /* has[d]: container at depth d already holds an element */
    const char *err_code;            /* set by gs_error */
    char err_msg[256];
} gs_w;
void gs_w_init(gs_w *w);
void gs_w_free(gs_w *w);
void gs_w_reset(gs_w *w);
void gs_w_begin_object(gs_w *w);
void gs_w_end_object(gs_w *w);
void gs_w_begin_array(gs_w *w);
void gs_w_end_array(gs_w *w);
void gs_w_key(gs_w *w, const char *key);
void gs_w_int(gs_w *w, int64_t v);
void gs_w_num(gs_w *w, double v);
void gs_w_bool(gs_w *w, int v);
void gs_w_null(gs_w *w);
void gs_w_str(gs_w *w, const char *s);            /* NULL writes null */
void gs_w_strn(gs_w *w, const char *s, size_t n);
void gs_w_strf(gs_w *w, const char *fmt, ...);    /* printf-formatted string value */
void gs_w_raw(gs_w *w, const char *json);         /* a pre-built JSON value, inserted as is */
void gs_w_str_array(gs_w *w, const char *const *items, size_t n); /* ["a","b"] */
/* key + value in one call */
#define gs_w_kint(w, k, v)  (gs_w_key((w), (k)), gs_w_int((w), (v)))
#define gs_w_knum(w, k, v)  (gs_w_key((w), (k)), gs_w_num((w), (v)))
#define gs_w_kstr(w, k, v)  (gs_w_key((w), (k)), gs_w_str((w), (v)))
#define gs_w_kbool(w, k, v) (gs_w_key((w), (k)), gs_w_bool((w), (v)))

/* ---- request reader -------------------------------------------------------------------------
 * Strict RFC 8259 subset: no trailing commas, no leading zeros, no comments, no raw control chars in
 * strings, nesting <= 64, one value per line with only whitespace after it. \u0000 is rejected.
 * Accessors accept NULL (an absent key) and return the default, so chains are safe. */
typedef enum { GS_NULL, GS_BOOL, GS_NUM, GS_STR, GS_ARR, GS_OBJ } gs_type;
typedef struct gs_val {
    gs_type type;
    int is_int;                 /* GS_NUM written as an integer literal that fits int64 (30, not 30.0 or 3e1) */
    int64_t i;
    double num;
    char *str;                  /* GS_STR */
    size_t len;                 /* GS_STR bytes, or element count of GS_ARR / GS_OBJ */
    struct gs_val **kids;       /* GS_ARR elements / GS_OBJ values */
    char **keys;                /* GS_OBJ keys, parallel to kids */
    size_t cap;
} gs_val;
gs_val *gs_parse(const char *s, size_t len, const char **err); /* NULL on malformed input; *err says why */
void gs_free(gs_val *v);
gs_type gs_typeof(const gs_val *v);                     /* NULL -> GS_NULL */
gs_val *gs_get(const gs_val *obj, const char *key);     /* NULL if absent or obj is not an object */
int gs_is_int(const gs_val *v);
int64_t gs_as_int(const gs_val *v, int64_t dflt);       /* dflt unless v is an integer */
double gs_as_num(const gs_val *v, double dflt);
int gs_as_bool(const gs_val *v, int dflt);
const char *gs_as_str(const gs_val *v);                 /* NULL unless v is a string */
size_t gs_arr_len(const gs_val *v);                     /* also element count of an object */
gs_val *gs_arr_at(const gs_val *v, size_t i);           /* also the i-th value of an object */
const char *gs_obj_key(const gs_val *v, size_t i);      /* the i-th key of an object */
int gs_get_int(const gs_val *obj, const char *key, int64_t *out); /* 1 if present and an integer */
/* step.buttons -> bitmask: bit k set when names[k] is held. Returns -1 on a non-string or unknown button
 * (answer bad_request), else 0. A missing/null array means no buttons. */
int gs_buttons_mask(const gs_val *arr, const char *const *names, int n, unsigned *mask);

/* ---- errors, ops, stdio loop ----------------------------------------------------------------- */
#define GS_BAD_REQUEST "bad_request"
#define GS_UNKNOWN_OP  "unknown_op"
#define GS_UNSUPPORTED "unsupported"
#define GS_INTERNAL    "internal"
/* In a callback: `return gs_error(w, GS_BAD_REQUEST, "frames must be >= 1");`. Always returns -1. */
int gs_error(gs_w *w, const char *code, const char *fmt, ...);
/* `return gs_ok(w);` after writing the payload (it is 0, for symmetry). */
static inline int gs_ok(gs_w *w) { (void)w; return 0; }

typedef struct gs_buf gs_dump;
typedef struct gs_ops {
    /* Every callback writes ONE JSON value (the "ok" payload) into w and returns gs_ok(w), or returns
     * gs_error(...). The loop adds {"id":..,"ok":..}. A NULL callback answers "unsupported". */
    int (*hello)(void *game, gs_w *w);
    int (*reset)(void *game, const gs_val *req, gs_w *w);    /* {tick:0, events?} */
    int (*step)(void *game, const gs_val *req, gs_w *w);     /* {tick, events} */
    int (*perceive)(void *game, const gs_val *req, gs_w *w); /* Perception */
    /* Canonical state: fill d with gs_dump_field_* in a FIXED order and set *tick. The loop answers
     * state_hash ({tick, hash}) and state_dump ({tick, dump}) from it. Required unless state_hash is set. */
    int (*dump)(void *game, gs_dump *d, int64_t *tick);
    int (*state_hash)(void *game, gs_w *w);                  /* optional: your own {tick, hash} (e.g. raw struct bytes) */
    int (*layout)(void *game, gs_w *w);                      /* optional */
} gs_ops;
/* Reads requests from stdin until EOF or quit. Returns 0 on EOF/quit, 1 if writing the protocol failed. */
int gs_run(const gs_ops *ops, void *game);

/* Call FIRST in main(), before the game or SDL initialize. Duplicates the real stdout fd for protocol
 * output (close-on-exec) and points fd 1 at stderr, so the game's printf/puts/SDL logging goes to stderr
 * and can never corrupt the protocol pipe. Returns 0, or -1 on failure. */
int gs_protect_stdout(void);
/* One protocol line (appends '\n'), written to the protected fd (fd 1 if gs_protect_stdout was not called). */
int gs_write_line(const char *s, size_t n);

/* ---- canonical dump and FNV-1a 64 -------------------------------------------------------------
 * Dump fields in a fixed order; never iterate a hash table by bucket or address, never print a pointer.
 * Lines are `key=value\n`; ints are decimal, numbers %.17g, string values escape \\ \n \r. */
void gs_dump_begin(gs_dump *d);
void gs_dump_field_int(gs_dump *d, const char *key, int64_t v);
void gs_dump_field_num(gs_dump *d, const char *key, double v);
void gs_dump_field_str(gs_dump *d, const char *key, const char *v);
void gs_dump_field_bool(gs_dump *d, const char *key, int v);
void gs_dump_end(gs_dump *d);                 /* currently only terminates the text; call it anyway */
#define GS_FNV_INIT 14695981039346656037ULL
uint64_t gs_fnv64_update(uint64_t h, const void *buf, size_t len); /* start from GS_FNV_INIT */
uint64_t gs_fnv64(const void *buf, size_t len);
void gs_fnv1a64(const void *buf, size_t len, char out[17]);        /* 16 lowercase hex digits + NUL */
void gs_dump_hash(const gs_dump *d, char out[17]);

/* ---- perception lines with provenance ---------------------------------------------------------- */
#define GS_GAME     "game"      /* read from the running game */
#define GS_DERIVED  "derived"   /* computed by a rule; pass the rule */
#define GS_AUTHORED "authored"  /* the adapter author's words; --strict hides these */
typedef struct gs_lines { gs_w lines; gs_buf text; int n; } gs_lines;
void gs_lines_init(gs_lines *L);
void gs_lines_free(gs_lines *L);
/* source: GS_GAME / GS_DERIVED / GS_AUTHORED, or NULL for unspecified; rule: only for GS_DERIVED, else NULL. */
void gs_line(gs_lines *L, const char *source, const char *rule, const char *fmt, ...);
/* Inside a Perception object: writes "text" (the lines joined by "\n") and "lines". */
void gs_w_lines(gs_w *w, const gs_lines *L);

#ifdef __cplusplus
}
#endif
#endif /* GRUESIGHT_H */

/* =========================================================================================== */
#ifdef GRUESIGHT_IMPLEMENTATION
#ifndef GRUESIGHT_IMPLEMENTATION_DONE
#define GRUESIGHT_IMPLEMENTATION_DONE

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* ---- buffer ---- */
void gs_buf_free(gs_buf *b) { free(b->buf); memset(b, 0, sizeof *b); }
void gs_buf_add(gs_buf *b, const void *s, size_t n) {
    if (b->oom) return;
    if (b->len + n + 1 > b->cap) {
        size_t cap = b->cap ? b->cap : 256;
        while (b->len + n + 1 > cap) cap *= 2;
        char *p = (char *)realloc(b->buf, cap);
        if (!p) { b->oom = 1; return; }
        b->buf = p; b->cap = cap;
    }
    if (n) memcpy(b->buf + b->len, s, n);
    b->len += n; b->buf[b->len] = 0;
}
static void gs__vprintf(gs_buf *b, const char *fmt, va_list ap) {
    char tmp[256]; va_list cp; va_copy(cp, ap);
    int n = vsnprintf(tmp, sizeof tmp, fmt, ap);
    if (n < 0) { va_end(cp); return; }
    if ((size_t)n < sizeof tmp) gs_buf_add(b, tmp, (size_t)n);
    else {
        char *big = (char *)malloc((size_t)n + 1);
        if (big) { vsnprintf(big, (size_t)n + 1, fmt, cp); gs_buf_add(b, big, (size_t)n); free(big); } else b->oom = 1;
    }
    va_end(cp);
}
void gs_buf_printf(gs_buf *b, const char *fmt, ...) { va_list ap; va_start(ap, fmt); gs__vprintf(b, fmt, ap); va_end(ap); }
static void gs__putc(gs_buf *b, char c) { gs_buf_add(b, &c, 1); }
static void gs__puts(gs_buf *b, const char *s) { gs_buf_add(b, s, strlen(s)); }

/* ---- writer ---- */
void gs_w_init(gs_w *w) { memset(w, 0, sizeof *w); }
void gs_w_free(gs_w *w) { gs_buf_free(&w->b); }
void gs_w_reset(gs_w *w) { w->b.len = 0; if (w->b.buf) w->b.buf[0] = 0; w->depth = 0; w->after_key = 0; w->has[0] = 0; w->err_code = NULL; w->err_msg[0] = 0; }
static void gs__sep(gs_w *w) {
    if (w->after_key) { w->after_key = 0; return; }
    if (w->has[w->depth]) gs__putc(&w->b, ',');
    w->has[w->depth] = 1;
}
static void gs__open(gs_w *w, char c) {
    gs__sep(w); gs__putc(&w->b, c);
    if (w->depth + 1 < GS_MAX_DEPTH) { w->depth++; w->has[w->depth] = 0; } else w->b.oom = 1;
}
static void gs__close(gs_w *w, char c) { if (w->depth > 0) w->depth--; gs__putc(&w->b, c); }
void gs_w_begin_object(gs_w *w) { gs__open(w, '{'); }
void gs_w_end_object(gs_w *w) { gs__close(w, '}'); }
void gs_w_begin_array(gs_w *w) { gs__open(w, '['); }
void gs_w_end_array(gs_w *w) { gs__close(w, ']'); }

/* length of the valid UTF-8 sequence at s (0 if invalid): rejects overlongs, surrogates, > U+10FFFF */
static int gs__utf8_len(const unsigned char *s, size_t n) {
    unsigned char c = s[0];
#define GS_CONT(k, lo, hi) ((k) < n && s[k] >= (lo) && s[k] <= (hi))
    if (c < 0x80) return 1;
    if (c >= 0xC2 && c <= 0xDF) return GS_CONT(1, 0x80, 0xBF) ? 2 : 0;
    if (c >= 0xE0 && c <= 0xEF) {
        unsigned char lo = c == 0xE0 ? 0xA0 : 0x80, hi = c == 0xED ? 0x9F : 0xBF;
        return GS_CONT(1, lo, hi) && GS_CONT(2, 0x80, 0xBF) ? 3 : 0;
    }
    if (c >= 0xF0 && c <= 0xF4) {
        unsigned char lo = c == 0xF0 ? 0x90 : 0x80, hi = c == 0xF4 ? 0x8F : 0xBF;
        return GS_CONT(1, lo, hi) && GS_CONT(2, 0x80, 0xBF) && GS_CONT(3, 0x80, 0xBF) ? 4 : 0;
    }
    return 0;
#undef GS_CONT
}
static void gs__quoted(gs_buf *b, const char *s, size_t n) {
    static const char hex[] = "0123456789abcdef";
    const unsigned char *p = (const unsigned char *)s; size_t i = 0;
    gs__putc(b, '"');
    while (i < n) {
        unsigned char c = p[i];
        if (c >= 0x80) {
            int k = gs__utf8_len(p + i, n - i);
            if (k) { gs_buf_add(b, p + i, (size_t)k); i += (size_t)k; }
            else { gs__puts(b, "\xEF\xBF\xBD"); i++; }
            continue;
        }
        i++;
        switch (c) {
        case '"': gs__puts(b, "\\\""); break;
        case '\\': gs__puts(b, "\\\\"); break;
        case '\n': gs__puts(b, "\\n"); break;
        case '\r': gs__puts(b, "\\r"); break;
        case '\t': gs__puts(b, "\\t"); break;
        case '\b': gs__puts(b, "\\b"); break;
        case '\f': gs__puts(b, "\\f"); break;
        default:
            if (c < 0x20) { char u[7] = {'\\', 'u', '0', '0', hex[c >> 4], hex[c & 15], 0}; gs__puts(b, u); }
            else gs__putc(b, (char)c);
        }
    }
    gs__putc(b, '"');
}
void gs_w_key(gs_w *w, const char *key) { gs__sep(w); gs__quoted(&w->b, key, strlen(key)); gs__putc(&w->b, ':'); w->after_key = 1; }
void gs_w_int(gs_w *w, int64_t v) { gs__sep(w); gs_buf_printf(&w->b, "%" PRId64, v); }
/* %.17g round-trips a double; force '.' even if the game called setlocale */
static void gs__fmt_num(char out[40], double v) {
    char *c;
    if (isnan(v)) { strcpy(out, "nan"); return; }
    if (isinf(v)) { strcpy(out, v < 0 ? "-inf" : "inf"); return; }
    snprintf(out, 40, "%.17g", v);
    for (c = out; *c; c++) if (*c == ',') *c = '.';
}
void gs_w_num(gs_w *w, double v) {
    char t[40]; gs__sep(w);
    if (!isfinite(v)) { gs__puts(&w->b, "null"); return; }
    gs__fmt_num(t, v); gs__puts(&w->b, t);
}
void gs_w_bool(gs_w *w, int v) { gs__sep(w); gs__puts(&w->b, v ? "true" : "false"); }
void gs_w_null(gs_w *w) { gs__sep(w); gs__puts(&w->b, "null"); }
void gs_w_strn(gs_w *w, const char *s, size_t n) { gs__sep(w); gs__quoted(&w->b, s, n); }
void gs_w_str(gs_w *w, const char *s) { if (s) gs_w_strn(w, s, strlen(s)); else gs_w_null(w); }
void gs_w_strf(gs_w *w, const char *fmt, ...) {
    gs_buf t; va_list ap; memset(&t, 0, sizeof t);
    va_start(ap, fmt); gs__vprintf(&t, fmt, ap); va_end(ap);
    gs_w_strn(w, t.buf ? t.buf : "", t.len);
    if (t.oom) w->b.oom = 1;
    gs_buf_free(&t);
}
void gs_w_raw(gs_w *w, const char *json) { gs__sep(w); gs__puts(&w->b, json); }
void gs_w_str_array(gs_w *w, const char *const *items, size_t n) {
    size_t i; gs_w_begin_array(w);
    for (i = 0; i < n; i++) gs_w_str(w, items[i]);
    gs_w_end_array(w);
}

/* ---- reader ---- */
typedef struct { const char *p, *end, *err; int depth; } gs__ps;
static gs_val *gs__value(gs__ps *s);
static gs_val *gs__new(gs_type t) { gs_val *v = (gs_val *)calloc(1, sizeof *v); if (v) v->type = t; return v; }
void gs_free(gs_val *v) {
    size_t i;
    if (!v) return;
    for (i = 0; i < v->len && (v->type == GS_ARR || v->type == GS_OBJ); i++) { gs_free(v->kids[i]); if (v->keys) free(v->keys[i]); }
    free(v->kids); free(v->keys); free(v->str); free(v);
}
static void gs__ws(gs__ps *s) { while (s->p < s->end && (*s->p == ' ' || *s->p == '\t' || *s->p == '\n' || *s->p == '\r')) s->p++; }
static gs_val *gs__fail(gs__ps *s, const char *msg) { if (!s->err) s->err = msg; return NULL; }
static int gs__push(gs_val *c, gs_val *kid, char *key) {
    if (c->len == c->cap) {
        size_t cap = c->cap ? c->cap * 2 : 4;
        gs_val **k = (gs_val **)realloc(c->kids, cap * sizeof *k);
        if (!k) return 0;
        c->kids = k;
        if (c->type == GS_OBJ) { char **ks = (char **)realloc(c->keys, cap * sizeof *ks); if (!ks) return 0; c->keys = ks; }
        c->cap = cap;
    }
    c->kids[c->len] = kid; if (c->type == GS_OBJ) c->keys[c->len] = key;
    c->len++; return 1;
}
static int gs__hex4(gs__ps *s, unsigned *out) {
    unsigned u = 0; int i;
    for (i = 0; i < 4; i++) {
        char c; unsigned d;
        if (s->p >= s->end) return 0;
        c = *s->p++;
        if (c >= '0' && c <= '9') d = (unsigned)(c - '0'); else if (c >= 'a' && c <= 'f') d = (unsigned)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') d = (unsigned)(c - 'A' + 10); else return 0;
        u = u * 16 + d;
    }
    *out = u; return 1;
}
static void gs__utf8(gs_buf *b, unsigned long cp) {
    char t[4]; size_t n;
    if (cp < 0x80) { t[0] = (char)cp; n = 1; }
    else if (cp < 0x800) { t[0] = (char)(0xC0 | (cp >> 6)); t[1] = (char)(0x80 | (cp & 63)); n = 2; }
    else if (cp < 0x10000) { t[0] = (char)(0xE0 | (cp >> 12)); t[1] = (char)(0x80 | ((cp >> 6) & 63)); t[2] = (char)(0x80 | (cp & 63)); n = 3; }
    else { t[0] = (char)(0xF0 | (cp >> 18)); t[1] = (char)(0x80 | ((cp >> 12) & 63)); t[2] = (char)(0x80 | ((cp >> 6) & 63)); t[3] = (char)(0x80 | (cp & 63)); n = 4; }
    gs_buf_add(b, t, n);
}
/* at the opening quote; returns a malloc'd NUL-terminated string (length in *n) or NULL */
static char *gs__string(gs__ps *s, size_t *n) {
    gs_buf b; memset(&b, 0, sizeof b); s->p++;
    gs_buf_add(&b, "", 0);
    for (;;) {
        unsigned char c;
        if (s->p >= s->end) { gs__fail(s, "unterminated string"); goto bad; }
        c = (unsigned char)*s->p++;
        if (c == '"') break;
        if (c < 0x20) { gs__fail(s, "control character in string"); goto bad; }
        if (c != '\\') { gs__putc(&b, (char)c); continue; }
        if (s->p >= s->end) { gs__fail(s, "unterminated string"); goto bad; }
        c = (unsigned char)*s->p++;
        switch (c) {
        case '"': case '\\': case '/': gs__putc(&b, (char)c); break;
        case 'b': gs__putc(&b, '\b'); break;
        case 'f': gs__putc(&b, '\f'); break;
        case 'n': gs__putc(&b, '\n'); break;
        case 'r': gs__putc(&b, '\r'); break;
        case 't': gs__putc(&b, '\t'); break;
        case 'u': {
            unsigned u, lo;
            if (!gs__hex4(s, &u)) { gs__fail(s, "bad \\u escape"); goto bad; }
            if (u >= 0xD800 && u <= 0xDBFF) {
                if (s->p + 1 < s->end && s->p[0] == '\\' && s->p[1] == 'u') {
                    s->p += 2;
                    if (!gs__hex4(s, &lo) || lo < 0xDC00 || lo > 0xDFFF) { gs__fail(s, "bad surrogate pair"); goto bad; }
                    u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                } else { gs__fail(s, "lone surrogate"); goto bad; }
            } else if (u >= 0xDC00 && u <= 0xDFFF) { gs__fail(s, "lone surrogate"); goto bad; }
            if (u == 0) { gs__fail(s, "\\u0000 is not supported"); goto bad; }
            gs__utf8(&b, u); break;
        }
        default: gs__fail(s, "bad escape"); goto bad;
        }
    }
    if (b.oom) { gs__fail(s, "out of memory"); goto bad; }
    *n = b.len; return b.buf;
bad:
    gs_buf_free(&b); return NULL;
}
static int gs__lit(gs__ps *s, const char *word) {
    size_t n = strlen(word);
    if ((size_t)(s->end - s->p) >= n && !memcmp(s->p, word, n)) { s->p += n; return 1; }
    return 0;
}
static gs_val *gs__number(gs__ps *s) {
    const char *st = s->p, *q = s->p; int frac = 0; char tmp[64]; size_t n; gs_val *v;
    if (q < s->end && *q == '-') q++;
    if (q >= s->end || *q < '0' || *q > '9') return gs__fail(s, "bad number");
    if (*q == '0') q++; else while (q < s->end && *q >= '0' && *q <= '9') q++;
    if (q < s->end && *q == '.') {
        frac = 1; q++;
        if (q >= s->end || *q < '0' || *q > '9') return gs__fail(s, "bad number");
        while (q < s->end && *q >= '0' && *q <= '9') q++;
    }
    if (q < s->end && (*q == 'e' || *q == 'E')) {
        frac = 1; q++;
        if (q < s->end && (*q == '+' || *q == '-')) q++;
        if (q >= s->end || *q < '0' || *q > '9') return gs__fail(s, "bad number");
        while (q < s->end && *q >= '0' && *q <= '9') q++;
    }
    n = (size_t)(q - st);
    if (n >= sizeof tmp) return gs__fail(s, "number too long");
    memcpy(tmp, st, n); tmp[n] = 0;
    if (!(v = gs__new(GS_NUM))) return gs__fail(s, "out of memory");
    v->num = strtod(tmp, NULL);
    if (!frac) { errno = 0; v->i = (int64_t)strtoll(tmp, NULL, 10); v->is_int = errno != ERANGE; }
    s->p = q; return v;
}
static gs_val *gs__container(gs__ps *s, int obj) {
    gs_val *c; char close = obj ? '}' : ']';
    if (s->depth >= GS_MAX_DEPTH) return gs__fail(s, "nested too deeply");
    if (!(c = gs__new(obj ? GS_OBJ : GS_ARR))) return gs__fail(s, "out of memory");
    s->p++; s->depth++; gs__ws(s);
    if (s->p < s->end && *s->p == close) { s->p++; s->depth--; return c; }
    for (;;) {
        char *key = NULL; size_t kn; gs_val *kid;
        gs__ws(s);
        if (obj) {
            if (s->p >= s->end || *s->p != '"') { gs__fail(s, "expected a string key"); goto bad; }
            if (!(key = gs__string(s, &kn))) goto bad;
            gs__ws(s);
            if (s->p >= s->end || *s->p != ':') { free(key); gs__fail(s, "expected ':'"); goto bad; }
            s->p++;
        }
        if (!(kid = gs__value(s))) { free(key); goto bad; }
        if (!gs__push(c, kid, key)) { gs_free(kid); free(key); gs__fail(s, "out of memory"); goto bad; }
        gs__ws(s);
        if (s->p < s->end && *s->p == ',') { s->p++; continue; }
        if (s->p < s->end && *s->p == close) { s->p++; s->depth--; return c; }
        gs__fail(s, obj ? "expected ',' or '}'" : "expected ',' or ']'"); goto bad;
    }
bad:
    gs_free(c); return NULL;
}
static gs_val *gs__value(gs__ps *s) {
    gs_val *v;
    gs__ws(s);
    if (s->p >= s->end) return gs__fail(s, "unexpected end of input");
    switch (*s->p) {
    case '{': return gs__container(s, 1);
    case '[': return gs__container(s, 0);
    case '"':
        if (!(v = gs__new(GS_STR))) return gs__fail(s, "out of memory");
        if (!(v->str = gs__string(s, &v->len))) { free(v); return NULL; }
        return v;
    case 't': if (!gs__lit(s, "true")) return gs__fail(s, "bad literal"); v = gs__new(GS_BOOL); if (v) v->i = 1; return v ? v : gs__fail(s, "out of memory");
    case 'f': if (!gs__lit(s, "false")) return gs__fail(s, "bad literal"); v = gs__new(GS_BOOL); return v ? v : gs__fail(s, "out of memory");
    case 'n': if (!gs__lit(s, "null")) return gs__fail(s, "bad literal"); v = gs__new(GS_NULL); return v ? v : gs__fail(s, "out of memory");
    default: return gs__number(s);
    }
}
gs_val *gs_parse(const char *str, size_t len, const char **err) {
    gs__ps s; gs_val *v;
    s.p = str; s.end = str + len; s.err = NULL; s.depth = 0;
    v = gs__value(&s);
    if (v) { gs__ws(&s); if (s.p != s.end) { gs_free(v); v = NULL; gs__fail(&s, "trailing characters"); } }
    if (!v && err) *err = s.err ? s.err : "parse error";
    return v;
}
gs_type gs_typeof(const gs_val *v) { return v ? v->type : GS_NULL; }
gs_val *gs_get(const gs_val *o, const char *key) {
    size_t i;
    if (!o || o->type != GS_OBJ) return NULL;
    for (i = 0; i < o->len; i++) if (!strcmp(o->keys[i], key)) return o->kids[i];
    return NULL;
}
int gs_is_int(const gs_val *v) { return v && v->type == GS_NUM && v->is_int; }
int64_t gs_as_int(const gs_val *v, int64_t d) { return gs_is_int(v) ? v->i : d; }
double gs_as_num(const gs_val *v, double d) { return v && v->type == GS_NUM ? v->num : d; }
int gs_as_bool(const gs_val *v, int d) { return v && v->type == GS_BOOL ? (int)v->i : d; }
const char *gs_as_str(const gs_val *v) { return v && v->type == GS_STR ? v->str : NULL; }
size_t gs_arr_len(const gs_val *v) { return v && (v->type == GS_ARR || v->type == GS_OBJ) ? v->len : 0; }
gs_val *gs_arr_at(const gs_val *v, size_t i) { return i < gs_arr_len(v) ? v->kids[i] : NULL; }
const char *gs_obj_key(const gs_val *v, size_t i) { return v && v->type == GS_OBJ && i < v->len ? v->keys[i] : NULL; }
int gs_get_int(const gs_val *o, const char *key, int64_t *out) { gs_val *v = gs_get(o, key); if (!gs_is_int(v)) return 0; *out = v->i; return 1; }
int gs_buttons_mask(const gs_val *arr, const char *const *names, int n, unsigned *mask) {
    size_t i; int k;
    *mask = 0;
    if (gs_typeof(arr) == GS_NULL) return 0;
    if (arr->type != GS_ARR) return -1;
    for (i = 0; i < arr->len; i++) {
        const char *b = gs_as_str(arr->kids[i]);
        for (k = 0; b && k < n; k++) if (!strcmp(b, names[k])) { *mask |= 1u << k; break; }
        if (!b || k == n) return -1;
    }
    return 0;
}

/* ---- errors, stdout protection, loop ---- */
int gs_error(gs_w *w, const char *code, const char *fmt, ...) {
    va_list ap;
    w->err_code = code;
    va_start(ap, fmt); vsnprintf(w->err_msg, sizeof w->err_msg, fmt, ap); va_end(ap);
    return -1;
}
static int gs__out_fd = 1;
int gs_protect_stdout(void) {
    int fd;
    fflush(stdout);
    fd = dup(1);
    if (fd < 0) return -1;
    if (dup2(2, 1) < 0) { close(fd); return -1; }
    fcntl(fd, F_SETFD, FD_CLOEXEC); /* a child the game spawns must not inherit the protocol pipe */
    gs__out_fd = fd;
    return 0;
}
int gs_write_line(const char *s, size_t n) {
    gs_buf b; size_t off = 0; memset(&b, 0, sizeof b);
    gs_buf_add(&b, s, n); gs__putc(&b, '\n');
    if (b.oom) { gs_buf_free(&b); return -1; }
    while (off < b.len) { /* write(2) is unbuffered, so every line is already "flushed" */
        ssize_t k = write(gs__out_fd, b.buf + off, b.len - off);
        if (k < 0) { if (errno == EINTR) continue; gs_buf_free(&b); return -1; }
        off += (size_t)k;
    }
    gs_buf_free(&b); return 0;
}
/* sends the response held in w; returns 1 if the protocol pipe failed, else 0 */
static int gs__send(gs_w *w) { return gs_write_line(w->b.buf, w->b.len) ? 1 : 0; }
static int gs__reply_error(gs_w *w, int has_id, int64_t id, const char *code, const char *msg) {
    char m[sizeof w->err_msg]; /* msg may point into w (err_msg), which gs_w_reset clears */
    snprintf(m, sizeof m, "%s", msg); msg = m;
    gs_w_reset(w); gs_w_begin_object(w);
    gs_w_key(w, "id"); if (has_id) gs_w_int(w, id); else gs_w_null(w);
    gs_w_key(w, "error"); gs_w_begin_object(w); gs_w_kstr(w, "code", code); gs_w_kstr(w, "message", msg); gs_w_end_object(w);
    gs_w_end_object(w);
    return gs__send(w);
}
/* {"id":ID,"ok":<what CALL writes>}; a failing or sloppy callback becomes an error response instead */
#define GS_RESPOND(CALL) do { \
        int rc_; size_t mark_; int d_; \
        gs_w_reset(w); gs_w_begin_object(w); \
        gs_w_key(w, "id"); if (has_id) gs_w_int(w, id); else gs_w_null(w); \
        gs_w_key(w, "ok"); mark_ = w->b.len; d_ = w->depth; \
        rc_ = (CALL); \
        if (rc_ == 0 && (w->depth != d_ || w->b.len == mark_ || w->err_code)) rc_ = gs_error(w, GS_INTERNAL, "callback wrote no payload, or left it unbalanced"); \
        if (rc_ == 0 && w->b.oom) rc_ = gs_error(w, GS_INTERNAL, "out of memory"); \
        if (rc_ != 0) status = gs__reply_error(w, has_id, id, w->err_code ? w->err_code : GS_INTERNAL, w->err_msg[0] ? w->err_msg : "callback failed"); \
        else { gs_w_end_object(w); status = gs__send(w); } } while (0)
uint64_t gs_fnv64_update(uint64_t h, const void *buf, size_t len) {
    const unsigned char *p = (const unsigned char *)buf; size_t i;
    for (i = 0; i < len; i++) { h ^= p[i]; h *= 1099511628211ULL; }
    return h;
}
uint64_t gs_fnv64(const void *buf, size_t len) { return gs_fnv64_update(GS_FNV_INIT, buf, len); }
void gs_fnv1a64(const void *buf, size_t len, char out[17]) { snprintf(out, 17, "%016" PRIx64, gs_fnv64(buf, len)); }
void gs_dump_hash(const gs_dump *d, char out[17]) { gs_fnv1a64(d->buf ? d->buf : "", d->len, out); }

static int gs__state_op(gs_w *w, const gs_ops *ops, void *g, int want_hash, int has_id, int64_t id) {
    gs_dump d; int64_t tick = 0; int r; memset(&d, 0, sizeof d);
    gs_w_reset(w); gs_w_begin_object(w);
    gs_w_key(w, "id"); if (has_id) gs_w_int(w, id); else gs_w_null(w);
    gs_w_key(w, "ok");
    r = ops->dump(g, &d, &tick);
    if (r == 0 && d.oom) r = gs_error(w, GS_INTERNAL, "out of memory");
    if (r != 0) { r = gs__reply_error(w, has_id, id, w->err_code ? w->err_code : GS_INTERNAL, w->err_msg[0] ? w->err_msg : "dump failed"); gs_buf_free(&d); return r; }
    gs_w_begin_object(w); gs_w_kint(w, "tick", tick);
    if (want_hash) { char h[17]; gs_dump_hash(&d, h); gs_w_kstr(w, "hash", h); }
    else { gs_w_key(w, "dump"); gs_w_strn(w, d.buf ? d.buf : "", d.len); }
    gs_w_end_object(w); gs_w_end_object(w);
    r = gs__send(w);
    gs_buf_free(&d);
    return r;
}

int gs_run(const gs_ops *ops, void *g) {
    gs_w wv, *w = &wv; gs_buf line; int status = 0;
    gs_w_init(w); memset(&line, 0, sizeof line);
    while (!status) {
        char chunk[4096]; int got = 0; const char *err = NULL; gs_val *req; const char *op; int has_id; int64_t id = 0;
        line.len = 0; if (line.buf) line.buf[0] = 0;
        while (fgets(chunk, sizeof chunk, stdin)) { /* read one whole line, however long */
            size_t n = strlen(chunk); got = 1; gs_buf_add(&line, chunk, n);
            if (n && chunk[n - 1] == '\n') break;
        }
        if (!got) break; /* EOF */
        { size_t i = 0; while (i < line.len && (line.buf[i] == ' ' || line.buf[i] == '\t' || line.buf[i] == '\r' || line.buf[i] == '\n')) i++; if (i == line.len) continue; }
        if (line.oom) { status = gs__reply_error(w, 0, 0, GS_INTERNAL, "out of memory"); continue; }
        req = gs_parse(line.buf, line.len, &err);
        if (!req) { char m[160]; snprintf(m, sizeof m, "malformed request: %s", err); status = gs__reply_error(w, 0, 0, GS_BAD_REQUEST, m); continue; }
        has_id = gs_get_int(req, "id", &id);
        if (req->type != GS_OBJ) status = gs__reply_error(w, 0, 0, GS_BAD_REQUEST, "request must be a JSON object");
        else if (!has_id) status = gs__reply_error(w, 0, 0, GS_BAD_REQUEST, "request needs an integer id");
        else if (!(op = gs_as_str(gs_get(req, "op")))) status = gs__reply_error(w, 1, id, GS_BAD_REQUEST, "request needs a string op");
        else if (!strcmp(op, "quit")) {
            gs_w_reset(w); gs_w_begin_object(w); gs_w_kint(w, "id", id); gs_w_key(w, "ok"); gs_w_begin_object(w); gs_w_end_object(w); gs_w_end_object(w);
            gs_write_line(w->b.buf, w->b.len); gs_free(req); break;
        }
        else if (!strcmp(op, "hello")) { if (ops->hello) GS_RESPOND(ops->hello(g, w)); else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "hello"); }
        else if (!strcmp(op, "reset")) { if (ops->reset) GS_RESPOND(ops->reset(g, req, w)); else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "reset"); }
        else if (!strcmp(op, "step")) { if (ops->step) GS_RESPOND(ops->step(g, req, w)); else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "step"); }
        else if (!strcmp(op, "perceive")) { if (ops->perceive) GS_RESPOND(ops->perceive(g, req, w)); else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "perceive"); }
        else if (!strcmp(op, "layout")) { if (ops->layout) GS_RESPOND(ops->layout(g, w)); else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "layout is not implemented"); }
        else if (!strcmp(op, "state_hash")) {
            if (ops->state_hash) GS_RESPOND(ops->state_hash(g, w));
            else if (ops->dump) status = gs__state_op(w, ops, g, 1, 1, id);
            else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "state_hash");
        }
        else if (!strcmp(op, "state_dump")) {
            if (ops->dump) status = gs__state_op(w, ops, g, 0, 1, id);
            else status = gs__reply_error(w, 1, id, GS_UNSUPPORTED, "state_dump is not implemented");
        }
        else status = gs__reply_error(w, 1, id, GS_UNKNOWN_OP, op);
        gs_free(req);
    }
    gs_w_free(w); gs_buf_free(&line);
    return status ? 1 : 0;
}

/* ---- dump ---- */
void gs_dump_begin(gs_dump *d) { d->len = 0; if (d->buf) d->buf[0] = 0; d->oom = 0; }
void gs_dump_end(gs_dump *d) { gs_buf_add(d, "", 0); }
void gs_dump_field_int(gs_dump *d, const char *key, int64_t v) { gs_buf_printf(d, "%s=%" PRId64 "\n", key, v); }
void gs_dump_field_num(gs_dump *d, const char *key, double v) { char t[40]; gs__fmt_num(t, v); gs_buf_printf(d, "%s=%s\n", key, t); }
void gs_dump_field_bool(gs_dump *d, const char *key, int v) { gs_buf_printf(d, "%s=%s\n", key, v ? "true" : "false"); }
void gs_dump_field_str(gs_dump *d, const char *key, const char *v) {
    gs__puts(d, key); gs__putc(d, '=');
    for (; v && *v; v++) { if (*v == '\\') gs__puts(d, "\\\\"); else if (*v == '\n') gs__puts(d, "\\n"); else if (*v == '\r') gs__puts(d, "\\r"); else gs__putc(d, *v); }
    gs__putc(d, '\n');
}

/* ---- lines ---- */
void gs_lines_init(gs_lines *L) { memset(L, 0, sizeof *L); gs_w_init(&L->lines); gs_w_begin_array(&L->lines); }
void gs_lines_free(gs_lines *L) { gs_w_free(&L->lines); gs_buf_free(&L->text); }
void gs_line(gs_lines *L, const char *source, const char *rule, const char *fmt, ...) {
    gs_buf t; va_list ap; memset(&t, 0, sizeof t);
    va_start(ap, fmt); gs__vprintf(&t, fmt, ap); va_end(ap);
    if (L->n++) gs__putc(&L->text, '\n');
    gs_buf_add(&L->text, t.buf ? t.buf : "", t.len);
    gs_w_begin_object(&L->lines);
    if (source) gs_w_kstr(&L->lines, "source", source);
    gs_w_key(&L->lines, "text"); gs_w_strn(&L->lines, t.buf ? t.buf : "", t.len);
    if (rule) gs_w_kstr(&L->lines, "rule", rule);
    gs_w_end_object(&L->lines);
    gs_buf_free(&t);
}
void gs_w_lines(gs_w *w, const gs_lines *L) {
    gs_w_key(w, "text"); gs_w_strn(w, L->text.buf ? L->text.buf : "", L->text.len);
    gs_w_key(w, "lines"); gs__sep(w);
    gs_buf_add(&w->b, L->lines.b.buf, L->lines.b.len); gs__putc(&w->b, ']');
    if (L->lines.b.oom || L->text.oom) w->b.oom = 1;
}

#endif /* GRUESIGHT_IMPLEMENTATION_DONE */
#endif /* GRUESIGHT_IMPLEMENTATION */
