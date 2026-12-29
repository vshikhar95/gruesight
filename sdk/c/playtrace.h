/* SPDX-License-Identifier: Apache-2.0 */
/* playtrace.h - single-header C kit for playtrace/1 adapters (stb style).
 *
 *   In exactly one .c file:   #define PLAYTRACE_IMPLEMENTATION
 *                             #include "playtrace.h"
 *   Everywhere else just include it.  C99, libc + POSIX unistd/fcntl only.  Not thread-safe.
 *
 * What you get (see sdk/c/README.md):
 *   - pt_w      JSON writer that follows the protocol's encoding rules (ints stay ints, [] and {} when empty)
 *   - pt_val    strict request parser (a small DOM) with pt_get / pt_as_* accessors
 *   - pt_run    the stdio loop: one JSON line in, one out, flush every line, quit -> {} -> return 0
 *   - pt_protect_stdout   keeps the game's printf/puts/SDL logging out of the protocol pipe
 *   - pt_dump   canonical "key=value\n" dump, FNV-1a 64 hash; the same text serves state_hash and state_dump
 *   - pt_lines  perception lines with provenance (text is always their join, as the core requires)
 *
 * Licence: same as the playtrace repository.
 */
#ifndef PLAYTRACE_H
#define PLAYTRACE_H

#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- growable buffer ---------------------------------------------------------------------- */
typedef struct pt_buf { char *buf; size_t len, cap; int oom; } pt_buf; /* buf is always NUL-terminated once used */
void pt_buf_free(pt_buf *b);
void pt_buf_add(pt_buf *b, const void *s, size_t n);
void pt_buf_printf(pt_buf *b, const char *fmt, ...);

/* ---- JSON writer ---------------------------------------------------------------------------
 * Commas and colons are inserted for you. Inside an object call pt_w_key first, then one value.
 * Integers: pt_w_int only (never "30.0"). Doubles: pt_w_num writes %.17g (NaN/inf become null).
 * Strings: escaped; valid UTF-8 passes through; invalid bytes become U+FFFD. */
#define PT_MAX_DEPTH 64
typedef struct pt_w {
    pt_buf b;
    int depth, after_key;
    unsigned char has[PT_MAX_DEPTH]; /* has[d]: container at depth d already holds an element */
    const char *err_code;            /* set by pt_error */
    char err_msg[256];
} pt_w;
void pt_w_init(pt_w *w);
void pt_w_free(pt_w *w);
void pt_w_reset(pt_w *w);
void pt_w_begin_object(pt_w *w);
void pt_w_end_object(pt_w *w);
void pt_w_begin_array(pt_w *w);
void pt_w_end_array(pt_w *w);
void pt_w_key(pt_w *w, const char *key);
void pt_w_int(pt_w *w, int64_t v);
void pt_w_num(pt_w *w, double v);
void pt_w_bool(pt_w *w, int v);
void pt_w_null(pt_w *w);
void pt_w_str(pt_w *w, const char *s);            /* NULL writes null */
void pt_w_strn(pt_w *w, const char *s, size_t n);
void pt_w_strf(pt_w *w, const char *fmt, ...);    /* printf-formatted string value */
void pt_w_raw(pt_w *w, const char *json);         /* a pre-built JSON value, inserted as is */
void pt_w_str_array(pt_w *w, const char *const *items, size_t n); /* ["a","b"] */
/* key + value in one call */
#define pt_w_kint(w, k, v)  (pt_w_key((w), (k)), pt_w_int((w), (v)))
#define pt_w_knum(w, k, v)  (pt_w_key((w), (k)), pt_w_num((w), (v)))
#define pt_w_kstr(w, k, v)  (pt_w_key((w), (k)), pt_w_str((w), (v)))
#define pt_w_kbool(w, k, v) (pt_w_key((w), (k)), pt_w_bool((w), (v)))

/* ---- request reader -------------------------------------------------------------------------
 * Strict RFC 8259 subset: no trailing commas, no leading zeros, no comments, no raw control chars in
 * strings, nesting <= 64, one value per line with only whitespace after it. \u0000 is rejected.
 * Accessors accept NULL (an absent key) and return the default, so chains are safe. */
typedef enum { PT_NULL, PT_BOOL, PT_NUM, PT_STR, PT_ARR, PT_OBJ } pt_type;
typedef struct pt_val {
    pt_type type;
    int is_int;                 /* PT_NUM written as an integer literal that fits int64 (30, not 30.0 or 3e1) */
    int64_t i;
    double num;
    char *str;                  /* PT_STR */
    size_t len;                 /* PT_STR bytes, or element count of PT_ARR / PT_OBJ */
    struct pt_val **kids;       /* PT_ARR elements / PT_OBJ values */
    char **keys;                /* PT_OBJ keys, parallel to kids */
    size_t cap;
} pt_val;
pt_val *pt_parse(const char *s, size_t len, const char **err); /* NULL on malformed input; *err says why */
void pt_free(pt_val *v);
pt_type pt_typeof(const pt_val *v);                     /* NULL -> PT_NULL */
pt_val *pt_get(const pt_val *obj, const char *key);     /* NULL if absent or obj is not an object */
int pt_is_int(const pt_val *v);
int64_t pt_as_int(const pt_val *v, int64_t dflt);       /* dflt unless v is an integer */
double pt_as_num(const pt_val *v, double dflt);
int pt_as_bool(const pt_val *v, int dflt);
const char *pt_as_str(const pt_val *v);                 /* NULL unless v is a string */
size_t pt_arr_len(const pt_val *v);                     /* also element count of an object */
pt_val *pt_arr_at(const pt_val *v, size_t i);           /* also the i-th value of an object */
const char *pt_obj_key(const pt_val *v, size_t i);      /* the i-th key of an object */
int pt_get_int(const pt_val *obj, const char *key, int64_t *out); /* 1 if present and an integer */
/* step.buttons -> bitmask: bit k set when names[k] is held. Returns -1 on a non-string or unknown button
 * (answer bad_request), else 0. A missing/null array means no buttons. */
int pt_buttons_mask(const pt_val *arr, const char *const *names, int n, unsigned *mask);

/* ---- errors, ops, stdio loop ----------------------------------------------------------------- */
#define PT_BAD_REQUEST "bad_request"
#define PT_UNKNOWN_OP  "unknown_op"
#define PT_UNSUPPORTED "unsupported"
#define PT_INTERNAL    "internal"
/* In a callback: `return pt_error(w, PT_BAD_REQUEST, "frames must be >= 1");`. Always returns -1. */
int pt_error(pt_w *w, const char *code, const char *fmt, ...);
/* `return pt_ok(w);` after writing the payload (it is 0, for symmetry). */
static inline int pt_ok(pt_w *w) { (void)w; return 0; }

typedef struct pt_buf pt_dump;
typedef struct pt_ops {
    /* Every callback writes ONE JSON value (the "ok" payload) into w and returns pt_ok(w), or returns
     * pt_error(...). The loop adds {"id":..,"ok":..}. A NULL callback answers "unsupported". */
    int (*hello)(void *game, pt_w *w);
    int (*reset)(void *game, const pt_val *req, pt_w *w);    /* {tick:0, events?} */
    int (*step)(void *game, const pt_val *req, pt_w *w);     /* {tick, events} */
    int (*perceive)(void *game, const pt_val *req, pt_w *w); /* Perception */
    /* Canonical state: fill d with pt_dump_field_* in a FIXED order and set *tick. The loop answers
     * state_hash ({tick, hash}) and state_dump ({tick, dump}) from it. Required unless state_hash is set. */
    int (*dump)(void *game, pt_dump *d, int64_t *tick);
    int (*state_hash)(void *game, pt_w *w);                  /* optional: your own {tick, hash} (e.g. raw struct bytes) */
    int (*layout)(void *game, pt_w *w);                      /* optional */
} pt_ops;
/* Reads requests from stdin until EOF or quit. Returns 0 on EOF/quit, 1 if writing the protocol failed. */
int pt_run(const pt_ops *ops, void *game);

/* Call FIRST in main(), before the game or SDL initialize. Duplicates the real stdout fd for protocol
 * output (close-on-exec) and points fd 1 at stderr, so the game's printf/puts/SDL logging goes to stderr
 * and can never corrupt the protocol pipe. Returns 0, or -1 on failure. */
int pt_protect_stdout(void);
/* One protocol line (appends '\n'), written to the protected fd (fd 1 if pt_protect_stdout was not called). */
int pt_write_line(const char *s, size_t n);

/* ---- canonical dump and FNV-1a 64 -------------------------------------------------------------
 * Dump fields in a fixed order; never iterate a hash table by bucket or address, never print a pointer.
 * Lines are `key=value\n`; ints are decimal, numbers %.17g, string values escape \\ \n \r. */
void pt_dump_begin(pt_dump *d);
void pt_dump_field_int(pt_dump *d, const char *key, int64_t v);
void pt_dump_field_num(pt_dump *d, const char *key, double v);
void pt_dump_field_str(pt_dump *d, const char *key, const char *v);
void pt_dump_field_bool(pt_dump *d, const char *key, int v);
void pt_dump_end(pt_dump *d);                 /* currently only terminates the text; call it anyway */
#define PT_FNV_INIT 14695981039346656037ULL
uint64_t pt_fnv64_update(uint64_t h, const void *buf, size_t len); /* start from PT_FNV_INIT */
uint64_t pt_fnv64(const void *buf, size_t len);
void pt_fnv1a64(const void *buf, size_t len, char out[17]);        /* 16 lowercase hex digits + NUL */
void pt_dump_hash(const pt_dump *d, char out[17]);

/* ---- perception lines with provenance ---------------------------------------------------------- */
#define PT_GAME     "game"      /* read from the running game */
#define PT_DERIVED  "derived"   /* computed by a rule; pass the rule */
#define PT_AUTHORED "authored"  /* the adapter author's words; --strict hides these */
typedef struct pt_lines { pt_w lines; pt_buf text; int n; } pt_lines;
void pt_lines_init(pt_lines *L);
void pt_lines_free(pt_lines *L);
/* source: PT_GAME / PT_DERIVED / PT_AUTHORED, or NULL for unspecified; rule: only for PT_DERIVED, else NULL. */
void pt_line(pt_lines *L, const char *source, const char *rule, const char *fmt, ...);
/* Inside a Perception object: writes "text" (the lines joined by "\n") and "lines". */
void pt_w_lines(pt_w *w, const pt_lines *L);

#ifdef __cplusplus
}
#endif
#endif /* PLAYTRACE_H */

/* =========================================================================================== */
#ifdef PLAYTRACE_IMPLEMENTATION
#ifndef PLAYTRACE_IMPLEMENTATION_DONE
#define PLAYTRACE_IMPLEMENTATION_DONE

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* ---- buffer ---- */
void pt_buf_free(pt_buf *b) { free(b->buf); memset(b, 0, sizeof *b); }
void pt_buf_add(pt_buf *b, const void *s, size_t n) {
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
static void pt__vprintf(pt_buf *b, const char *fmt, va_list ap) {
    char tmp[256]; va_list cp; va_copy(cp, ap);
    int n = vsnprintf(tmp, sizeof tmp, fmt, ap);
    if (n < 0) { va_end(cp); return; }
    if ((size_t)n < sizeof tmp) pt_buf_add(b, tmp, (size_t)n);
    else {
        char *big = (char *)malloc((size_t)n + 1);
        if (big) { vsnprintf(big, (size_t)n + 1, fmt, cp); pt_buf_add(b, big, (size_t)n); free(big); } else b->oom = 1;
    }
    va_end(cp);
}
void pt_buf_printf(pt_buf *b, const char *fmt, ...) { va_list ap; va_start(ap, fmt); pt__vprintf(b, fmt, ap); va_end(ap); }
static void pt__putc(pt_buf *b, char c) { pt_buf_add(b, &c, 1); }
static void pt__puts(pt_buf *b, const char *s) { pt_buf_add(b, s, strlen(s)); }

/* ---- writer ---- */
void pt_w_init(pt_w *w) { memset(w, 0, sizeof *w); }
void pt_w_free(pt_w *w) { pt_buf_free(&w->b); }
void pt_w_reset(pt_w *w) { w->b.len = 0; if (w->b.buf) w->b.buf[0] = 0; w->depth = 0; w->after_key = 0; w->has[0] = 0; w->err_code = NULL; w->err_msg[0] = 0; }
static void pt__sep(pt_w *w) {
    if (w->after_key) { w->after_key = 0; return; }
    if (w->has[w->depth]) pt__putc(&w->b, ',');
    w->has[w->depth] = 1;
}
static void pt__open(pt_w *w, char c) {
    pt__sep(w); pt__putc(&w->b, c);
    if (w->depth + 1 < PT_MAX_DEPTH) { w->depth++; w->has[w->depth] = 0; } else w->b.oom = 1;
}
static void pt__close(pt_w *w, char c) { if (w->depth > 0) w->depth--; pt__putc(&w->b, c); }
void pt_w_begin_object(pt_w *w) { pt__open(w, '{'); }
void pt_w_end_object(pt_w *w) { pt__close(w, '}'); }
void pt_w_begin_array(pt_w *w) { pt__open(w, '['); }
void pt_w_end_array(pt_w *w) { pt__close(w, ']'); }

/* length of the valid UTF-8 sequence at s (0 if invalid): rejects overlongs, surrogates, > U+10FFFF */
static int pt__utf8_len(const unsigned char *s, size_t n) {
    unsigned char c = s[0];
#define PT_CONT(k, lo, hi) ((k) < n && s[k] >= (lo) && s[k] <= (hi))
    if (c < 0x80) return 1;
    if (c >= 0xC2 && c <= 0xDF) return PT_CONT(1, 0x80, 0xBF) ? 2 : 0;
    if (c >= 0xE0 && c <= 0xEF) {
        unsigned char lo = c == 0xE0 ? 0xA0 : 0x80, hi = c == 0xED ? 0x9F : 0xBF;
        return PT_CONT(1, lo, hi) && PT_CONT(2, 0x80, 0xBF) ? 3 : 0;
    }
    if (c >= 0xF0 && c <= 0xF4) {
        unsigned char lo = c == 0xF0 ? 0x90 : 0x80, hi = c == 0xF4 ? 0x8F : 0xBF;
        return PT_CONT(1, lo, hi) && PT_CONT(2, 0x80, 0xBF) && PT_CONT(3, 0x80, 0xBF) ? 4 : 0;
    }
    return 0;
#undef PT_CONT
}
static void pt__quoted(pt_buf *b, const char *s, size_t n) {
    static const char hex[] = "0123456789abcdef";
    const unsigned char *p = (const unsigned char *)s; size_t i = 0;
    pt__putc(b, '"');
    while (i < n) {
        unsigned char c = p[i];
        if (c >= 0x80) {
            int k = pt__utf8_len(p + i, n - i);
            if (k) { pt_buf_add(b, p + i, (size_t)k); i += (size_t)k; }
            else { pt__puts(b, "\xEF\xBF\xBD"); i++; }
            continue;
        }
        i++;
        switch (c) {
        case '"': pt__puts(b, "\\\""); break;
        case '\\': pt__puts(b, "\\\\"); break;
        case '\n': pt__puts(b, "\\n"); break;
        case '\r': pt__puts(b, "\\r"); break;
        case '\t': pt__puts(b, "\\t"); break;
        case '\b': pt__puts(b, "\\b"); break;
        case '\f': pt__puts(b, "\\f"); break;
        default:
            if (c < 0x20) { char u[7] = {'\\', 'u', '0', '0', hex[c >> 4], hex[c & 15], 0}; pt__puts(b, u); }
            else pt__putc(b, (char)c);
        }
    }
    pt__putc(b, '"');
}
void pt_w_key(pt_w *w, const char *key) { pt__sep(w); pt__quoted(&w->b, key, strlen(key)); pt__putc(&w->b, ':'); w->after_key = 1; }
void pt_w_int(pt_w *w, int64_t v) { pt__sep(w); pt_buf_printf(&w->b, "%" PRId64, v); }
/* %.17g round-trips a double; force '.' even if the game called setlocale */
static void pt__fmt_num(char out[40], double v) {
    char *c;
    if (isnan(v)) { strcpy(out, "nan"); return; }
    if (isinf(v)) { strcpy(out, v < 0 ? "-inf" : "inf"); return; }
    snprintf(out, 40, "%.17g", v);
    for (c = out; *c; c++) if (*c == ',') *c = '.';
}
void pt_w_num(pt_w *w, double v) {
    char t[40]; pt__sep(w);
    if (!isfinite(v)) { pt__puts(&w->b, "null"); return; }
    pt__fmt_num(t, v); pt__puts(&w->b, t);
}
void pt_w_bool(pt_w *w, int v) { pt__sep(w); pt__puts(&w->b, v ? "true" : "false"); }
void pt_w_null(pt_w *w) { pt__sep(w); pt__puts(&w->b, "null"); }
void pt_w_strn(pt_w *w, const char *s, size_t n) { pt__sep(w); pt__quoted(&w->b, s, n); }
void pt_w_str(pt_w *w, const char *s) { if (s) pt_w_strn(w, s, strlen(s)); else pt_w_null(w); }
void pt_w_strf(pt_w *w, const char *fmt, ...) {
    pt_buf t; va_list ap; memset(&t, 0, sizeof t);
    va_start(ap, fmt); pt__vprintf(&t, fmt, ap); va_end(ap);
    pt_w_strn(w, t.buf ? t.buf : "", t.len);
    if (t.oom) w->b.oom = 1;
    pt_buf_free(&t);
}
void pt_w_raw(pt_w *w, const char *json) { pt__sep(w); pt__puts(&w->b, json); }
void pt_w_str_array(pt_w *w, const char *const *items, size_t n) {
    size_t i; pt_w_begin_array(w);
    for (i = 0; i < n; i++) pt_w_str(w, items[i]);
    pt_w_end_array(w);
}

/* ---- reader ---- */
typedef struct { const char *p, *end, *err; int depth; } pt__ps;
static pt_val *pt__value(pt__ps *s);
static pt_val *pt__new(pt_type t) { pt_val *v = (pt_val *)calloc(1, sizeof *v); if (v) v->type = t; return v; }
void pt_free(pt_val *v) {
    size_t i;
    if (!v) return;
    for (i = 0; i < v->len && (v->type == PT_ARR || v->type == PT_OBJ); i++) { pt_free(v->kids[i]); if (v->keys) free(v->keys[i]); }
    free(v->kids); free(v->keys); free(v->str); free(v);
}
static void pt__ws(pt__ps *s) { while (s->p < s->end && (*s->p == ' ' || *s->p == '\t' || *s->p == '\n' || *s->p == '\r')) s->p++; }
static pt_val *pt__fail(pt__ps *s, const char *msg) { if (!s->err) s->err = msg; return NULL; }
static int pt__push(pt_val *c, pt_val *kid, char *key) {
    if (c->len == c->cap) {
        size_t cap = c->cap ? c->cap * 2 : 4;
        pt_val **k = (pt_val **)realloc(c->kids, cap * sizeof *k);
        if (!k) return 0;
        c->kids = k;
        if (c->type == PT_OBJ) { char **ks = (char **)realloc(c->keys, cap * sizeof *ks); if (!ks) return 0; c->keys = ks; }
        c->cap = cap;
    }
    c->kids[c->len] = kid; if (c->type == PT_OBJ) c->keys[c->len] = key;
    c->len++; return 1;
}
static int pt__hex4(pt__ps *s, unsigned *out) {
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
static void pt__utf8(pt_buf *b, unsigned long cp) {
    char t[4]; size_t n;
    if (cp < 0x80) { t[0] = (char)cp; n = 1; }
    else if (cp < 0x800) { t[0] = (char)(0xC0 | (cp >> 6)); t[1] = (char)(0x80 | (cp & 63)); n = 2; }
    else if (cp < 0x10000) { t[0] = (char)(0xE0 | (cp >> 12)); t[1] = (char)(0x80 | ((cp >> 6) & 63)); t[2] = (char)(0x80 | (cp & 63)); n = 3; }
    else { t[0] = (char)(0xF0 | (cp >> 18)); t[1] = (char)(0x80 | ((cp >> 12) & 63)); t[2] = (char)(0x80 | ((cp >> 6) & 63)); t[3] = (char)(0x80 | (cp & 63)); n = 4; }
    pt_buf_add(b, t, n);
}
/* at the opening quote; returns a malloc'd NUL-terminated string (length in *n) or NULL */
static char *pt__string(pt__ps *s, size_t *n) {
    pt_buf b; memset(&b, 0, sizeof b); s->p++;
    pt_buf_add(&b, "", 0);
    for (;;) {
        unsigned char c;
        if (s->p >= s->end) { pt__fail(s, "unterminated string"); goto bad; }
        c = (unsigned char)*s->p++;
        if (c == '"') break;
        if (c < 0x20) { pt__fail(s, "control character in string"); goto bad; }
        if (c != '\\') { pt__putc(&b, (char)c); continue; }
        if (s->p >= s->end) { pt__fail(s, "unterminated string"); goto bad; }
        c = (unsigned char)*s->p++;
        switch (c) {
        case '"': case '\\': case '/': pt__putc(&b, (char)c); break;
        case 'b': pt__putc(&b, '\b'); break;
        case 'f': pt__putc(&b, '\f'); break;
        case 'n': pt__putc(&b, '\n'); break;
        case 'r': pt__putc(&b, '\r'); break;
        case 't': pt__putc(&b, '\t'); break;
        case 'u': {
            unsigned u, lo;
            if (!pt__hex4(s, &u)) { pt__fail(s, "bad \\u escape"); goto bad; }
            if (u >= 0xD800 && u <= 0xDBFF) {
                if (s->p + 1 < s->end && s->p[0] == '\\' && s->p[1] == 'u') {
                    s->p += 2;
                    if (!pt__hex4(s, &lo) || lo < 0xDC00 || lo > 0xDFFF) { pt__fail(s, "bad surrogate pair"); goto bad; }
                    u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                } else { pt__fail(s, "lone surrogate"); goto bad; }
            } else if (u >= 0xDC00 && u <= 0xDFFF) { pt__fail(s, "lone surrogate"); goto bad; }
            if (u == 0) { pt__fail(s, "\\u0000 is not supported"); goto bad; }
            pt__utf8(&b, u); break;
        }
        default: pt__fail(s, "bad escape"); goto bad;
        }
    }
    if (b.oom) { pt__fail(s, "out of memory"); goto bad; }
    *n = b.len; return b.buf;
bad:
    pt_buf_free(&b); return NULL;
}
static int pt__lit(pt__ps *s, const char *word) {
    size_t n = strlen(word);
    if ((size_t)(s->end - s->p) >= n && !memcmp(s->p, word, n)) { s->p += n; return 1; }
    return 0;
}
static pt_val *pt__number(pt__ps *s) {
    const char *st = s->p, *q = s->p; int frac = 0; char tmp[64]; size_t n; pt_val *v;
    if (q < s->end && *q == '-') q++;
    if (q >= s->end || *q < '0' || *q > '9') return pt__fail(s, "bad number");
    if (*q == '0') q++; else while (q < s->end && *q >= '0' && *q <= '9') q++;
    if (q < s->end && *q == '.') {
        frac = 1; q++;
        if (q >= s->end || *q < '0' || *q > '9') return pt__fail(s, "bad number");
        while (q < s->end && *q >= '0' && *q <= '9') q++;
    }
    if (q < s->end && (*q == 'e' || *q == 'E')) {
        frac = 1; q++;
        if (q < s->end && (*q == '+' || *q == '-')) q++;
        if (q >= s->end || *q < '0' || *q > '9') return pt__fail(s, "bad number");
        while (q < s->end && *q >= '0' && *q <= '9') q++;
    }
    n = (size_t)(q - st);
    if (n >= sizeof tmp) return pt__fail(s, "number too long");
    memcpy(tmp, st, n); tmp[n] = 0;
    if (!(v = pt__new(PT_NUM))) return pt__fail(s, "out of memory");
    v->num = strtod(tmp, NULL);
    if (!frac) { errno = 0; v->i = (int64_t)strtoll(tmp, NULL, 10); v->is_int = errno != ERANGE; }
    s->p = q; return v;
}
static pt_val *pt__container(pt__ps *s, int obj) {
    pt_val *c; char close = obj ? '}' : ']';
    if (s->depth >= PT_MAX_DEPTH) return pt__fail(s, "nested too deeply");
    if (!(c = pt__new(obj ? PT_OBJ : PT_ARR))) return pt__fail(s, "out of memory");
    s->p++; s->depth++; pt__ws(s);
    if (s->p < s->end && *s->p == close) { s->p++; s->depth--; return c; }
    for (;;) {
        char *key = NULL; size_t kn; pt_val *kid;
        pt__ws(s);
        if (obj) {
            if (s->p >= s->end || *s->p != '"') { pt__fail(s, "expected a string key"); goto bad; }
            if (!(key = pt__string(s, &kn))) goto bad;
            pt__ws(s);
            if (s->p >= s->end || *s->p != ':') { free(key); pt__fail(s, "expected ':'"); goto bad; }
            s->p++;
        }
        if (!(kid = pt__value(s))) { free(key); goto bad; }
        if (!pt__push(c, kid, key)) { pt_free(kid); free(key); pt__fail(s, "out of memory"); goto bad; }
        pt__ws(s);
        if (s->p < s->end && *s->p == ',') { s->p++; continue; }
        if (s->p < s->end && *s->p == close) { s->p++; s->depth--; return c; }
        pt__fail(s, obj ? "expected ',' or '}'" : "expected ',' or ']'"); goto bad;
    }
bad:
    pt_free(c); return NULL;
}
static pt_val *pt__value(pt__ps *s) {
    pt_val *v;
    pt__ws(s);
    if (s->p >= s->end) return pt__fail(s, "unexpected end of input");
    switch (*s->p) {
    case '{': return pt__container(s, 1);
    case '[': return pt__container(s, 0);
    case '"':
        if (!(v = pt__new(PT_STR))) return pt__fail(s, "out of memory");
        if (!(v->str = pt__string(s, &v->len))) { free(v); return NULL; }
        return v;
    case 't': if (!pt__lit(s, "true")) return pt__fail(s, "bad literal"); v = pt__new(PT_BOOL); if (v) v->i = 1; return v ? v : pt__fail(s, "out of memory");
    case 'f': if (!pt__lit(s, "false")) return pt__fail(s, "bad literal"); v = pt__new(PT_BOOL); return v ? v : pt__fail(s, "out of memory");
    case 'n': if (!pt__lit(s, "null")) return pt__fail(s, "bad literal"); v = pt__new(PT_NULL); return v ? v : pt__fail(s, "out of memory");
    default: return pt__number(s);
    }
}
pt_val *pt_parse(const char *str, size_t len, const char **err) {
    pt__ps s; pt_val *v;
    s.p = str; s.end = str + len; s.err = NULL; s.depth = 0;
    v = pt__value(&s);
    if (v) { pt__ws(&s); if (s.p != s.end) { pt_free(v); v = NULL; pt__fail(&s, "trailing characters"); } }
    if (!v && err) *err = s.err ? s.err : "parse error";
    return v;
}
pt_type pt_typeof(const pt_val *v) { return v ? v->type : PT_NULL; }
pt_val *pt_get(const pt_val *o, const char *key) {
    size_t i;
    if (!o || o->type != PT_OBJ) return NULL;
    for (i = 0; i < o->len; i++) if (!strcmp(o->keys[i], key)) return o->kids[i];
    return NULL;
}
int pt_is_int(const pt_val *v) { return v && v->type == PT_NUM && v->is_int; }
int64_t pt_as_int(const pt_val *v, int64_t d) { return pt_is_int(v) ? v->i : d; }
double pt_as_num(const pt_val *v, double d) { return v && v->type == PT_NUM ? v->num : d; }
int pt_as_bool(const pt_val *v, int d) { return v && v->type == PT_BOOL ? (int)v->i : d; }
const char *pt_as_str(const pt_val *v) { return v && v->type == PT_STR ? v->str : NULL; }
size_t pt_arr_len(const pt_val *v) { return v && (v->type == PT_ARR || v->type == PT_OBJ) ? v->len : 0; }
pt_val *pt_arr_at(const pt_val *v, size_t i) { return i < pt_arr_len(v) ? v->kids[i] : NULL; }
const char *pt_obj_key(const pt_val *v, size_t i) { return v && v->type == PT_OBJ && i < v->len ? v->keys[i] : NULL; }
int pt_get_int(const pt_val *o, const char *key, int64_t *out) { pt_val *v = pt_get(o, key); if (!pt_is_int(v)) return 0; *out = v->i; return 1; }
int pt_buttons_mask(const pt_val *arr, const char *const *names, int n, unsigned *mask) {
    size_t i; int k;
    *mask = 0;
    if (pt_typeof(arr) == PT_NULL) return 0;
    if (arr->type != PT_ARR) return -1;
    for (i = 0; i < arr->len; i++) {
        const char *b = pt_as_str(arr->kids[i]);
        for (k = 0; b && k < n; k++) if (!strcmp(b, names[k])) { *mask |= 1u << k; break; }
        if (!b || k == n) return -1;
    }
    return 0;
}

/* ---- errors, stdout protection, loop ---- */
int pt_error(pt_w *w, const char *code, const char *fmt, ...) {
    va_list ap;
    w->err_code = code;
    va_start(ap, fmt); vsnprintf(w->err_msg, sizeof w->err_msg, fmt, ap); va_end(ap);
    return -1;
}
static int pt__out_fd = 1;
int pt_protect_stdout(void) {
    int fd;
    fflush(stdout);
    fd = dup(1);
    if (fd < 0) return -1;
    if (dup2(2, 1) < 0) { close(fd); return -1; }
    fcntl(fd, F_SETFD, FD_CLOEXEC); /* a child the game spawns must not inherit the protocol pipe */
    pt__out_fd = fd;
    return 0;
}
int pt_write_line(const char *s, size_t n) {
    pt_buf b; size_t off = 0; memset(&b, 0, sizeof b);
    pt_buf_add(&b, s, n); pt__putc(&b, '\n');
    if (b.oom) { pt_buf_free(&b); return -1; }
    while (off < b.len) { /* write(2) is unbuffered, so every line is already "flushed" */
        ssize_t k = write(pt__out_fd, b.buf + off, b.len - off);
        if (k < 0) { if (errno == EINTR) continue; pt_buf_free(&b); return -1; }
        off += (size_t)k;
    }
    pt_buf_free(&b); return 0;
}
/* sends the response held in w; returns 1 if the protocol pipe failed, else 0 */
static int pt__send(pt_w *w) { return pt_write_line(w->b.buf, w->b.len) ? 1 : 0; }
static int pt__reply_error(pt_w *w, int has_id, int64_t id, const char *code, const char *msg) {
    char m[sizeof w->err_msg]; /* msg may point into w (err_msg), which pt_w_reset clears */
    snprintf(m, sizeof m, "%s", msg); msg = m;
    pt_w_reset(w); pt_w_begin_object(w);
    pt_w_key(w, "id"); if (has_id) pt_w_int(w, id); else pt_w_null(w);
    pt_w_key(w, "error"); pt_w_begin_object(w); pt_w_kstr(w, "code", code); pt_w_kstr(w, "message", msg); pt_w_end_object(w);
    pt_w_end_object(w);
    return pt__send(w);
}
/* {"id":ID,"ok":<what CALL writes>}; a failing or sloppy callback becomes an error response instead */
#define PT_RESPOND(CALL) do { \
        int rc_; size_t mark_; int d_; \
        pt_w_reset(w); pt_w_begin_object(w); \
        pt_w_key(w, "id"); if (has_id) pt_w_int(w, id); else pt_w_null(w); \
        pt_w_key(w, "ok"); mark_ = w->b.len; d_ = w->depth; \
        rc_ = (CALL); \
        if (rc_ == 0 && (w->depth != d_ || w->b.len == mark_ || w->err_code)) rc_ = pt_error(w, PT_INTERNAL, "callback wrote no payload, or left it unbalanced"); \
        if (rc_ == 0 && w->b.oom) rc_ = pt_error(w, PT_INTERNAL, "out of memory"); \
        if (rc_ != 0) status = pt__reply_error(w, has_id, id, w->err_code ? w->err_code : PT_INTERNAL, w->err_msg[0] ? w->err_msg : "callback failed"); \
        else { pt_w_end_object(w); status = pt__send(w); } } while (0)
uint64_t pt_fnv64_update(uint64_t h, const void *buf, size_t len) {
    const unsigned char *p = (const unsigned char *)buf; size_t i;
    for (i = 0; i < len; i++) { h ^= p[i]; h *= 1099511628211ULL; }
    return h;
}
uint64_t pt_fnv64(const void *buf, size_t len) { return pt_fnv64_update(PT_FNV_INIT, buf, len); }
void pt_fnv1a64(const void *buf, size_t len, char out[17]) { snprintf(out, 17, "%016" PRIx64, pt_fnv64(buf, len)); }
void pt_dump_hash(const pt_dump *d, char out[17]) { pt_fnv1a64(d->buf ? d->buf : "", d->len, out); }

static int pt__state_op(pt_w *w, const pt_ops *ops, void *g, int want_hash, int has_id, int64_t id) {
    pt_dump d; int64_t tick = 0; int r; memset(&d, 0, sizeof d);
    pt_w_reset(w); pt_w_begin_object(w);
    pt_w_key(w, "id"); if (has_id) pt_w_int(w, id); else pt_w_null(w);
    pt_w_key(w, "ok");
    r = ops->dump(g, &d, &tick);
    if (r == 0 && d.oom) r = pt_error(w, PT_INTERNAL, "out of memory");
    if (r != 0) { r = pt__reply_error(w, has_id, id, w->err_code ? w->err_code : PT_INTERNAL, w->err_msg[0] ? w->err_msg : "dump failed"); pt_buf_free(&d); return r; }
    pt_w_begin_object(w); pt_w_kint(w, "tick", tick);
    if (want_hash) { char h[17]; pt_dump_hash(&d, h); pt_w_kstr(w, "hash", h); }
    else { pt_w_key(w, "dump"); pt_w_strn(w, d.buf ? d.buf : "", d.len); }
    pt_w_end_object(w); pt_w_end_object(w);
    r = pt__send(w);
    pt_buf_free(&d);
    return r;
}

int pt_run(const pt_ops *ops, void *g) {
    pt_w wv, *w = &wv; pt_buf line; int status = 0;
    pt_w_init(w); memset(&line, 0, sizeof line);
    while (!status) {
        char chunk[4096]; int got = 0; const char *err = NULL; pt_val *req; const char *op; int has_id; int64_t id = 0;
        line.len = 0; if (line.buf) line.buf[0] = 0;
        while (fgets(chunk, sizeof chunk, stdin)) { /* read one whole line, however long */
            size_t n = strlen(chunk); got = 1; pt_buf_add(&line, chunk, n);
            if (n && chunk[n - 1] == '\n') break;
        }
        if (!got) break; /* EOF */
        { size_t i = 0; while (i < line.len && (line.buf[i] == ' ' || line.buf[i] == '\t' || line.buf[i] == '\r' || line.buf[i] == '\n')) i++; if (i == line.len) continue; }
        if (line.oom) { status = pt__reply_error(w, 0, 0, PT_INTERNAL, "out of memory"); continue; }
        req = pt_parse(line.buf, line.len, &err);
        if (!req) { char m[160]; snprintf(m, sizeof m, "malformed request: %s", err); status = pt__reply_error(w, 0, 0, PT_BAD_REQUEST, m); continue; }
        has_id = pt_get_int(req, "id", &id);
        if (req->type != PT_OBJ) status = pt__reply_error(w, 0, 0, PT_BAD_REQUEST, "request must be a JSON object");
        else if (!has_id) status = pt__reply_error(w, 0, 0, PT_BAD_REQUEST, "request needs an integer id");
        else if (!(op = pt_as_str(pt_get(req, "op")))) status = pt__reply_error(w, 1, id, PT_BAD_REQUEST, "request needs a string op");
        else if (!strcmp(op, "quit")) {
            pt_w_reset(w); pt_w_begin_object(w); pt_w_kint(w, "id", id); pt_w_key(w, "ok"); pt_w_begin_object(w); pt_w_end_object(w); pt_w_end_object(w);
            pt_write_line(w->b.buf, w->b.len); pt_free(req); break;
        }
        else if (!strcmp(op, "hello")) { if (ops->hello) PT_RESPOND(ops->hello(g, w)); else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "hello"); }
        else if (!strcmp(op, "reset")) { if (ops->reset) PT_RESPOND(ops->reset(g, req, w)); else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "reset"); }
        else if (!strcmp(op, "step")) { if (ops->step) PT_RESPOND(ops->step(g, req, w)); else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "step"); }
        else if (!strcmp(op, "perceive")) { if (ops->perceive) PT_RESPOND(ops->perceive(g, req, w)); else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "perceive"); }
        else if (!strcmp(op, "layout")) { if (ops->layout) PT_RESPOND(ops->layout(g, w)); else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "layout is not implemented"); }
        else if (!strcmp(op, "state_hash")) {
            if (ops->state_hash) PT_RESPOND(ops->state_hash(g, w));
            else if (ops->dump) status = pt__state_op(w, ops, g, 1, 1, id);
            else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "state_hash");
        }
        else if (!strcmp(op, "state_dump")) {
            if (ops->dump) status = pt__state_op(w, ops, g, 0, 1, id);
            else status = pt__reply_error(w, 1, id, PT_UNSUPPORTED, "state_dump is not implemented");
        }
        else status = pt__reply_error(w, 1, id, PT_UNKNOWN_OP, op);
        pt_free(req);
    }
    pt_w_free(w); pt_buf_free(&line);
    return status ? 1 : 0;
}

/* ---- dump ---- */
void pt_dump_begin(pt_dump *d) { d->len = 0; if (d->buf) d->buf[0] = 0; d->oom = 0; }
void pt_dump_end(pt_dump *d) { pt_buf_add(d, "", 0); }
void pt_dump_field_int(pt_dump *d, const char *key, int64_t v) { pt_buf_printf(d, "%s=%" PRId64 "\n", key, v); }
void pt_dump_field_num(pt_dump *d, const char *key, double v) { char t[40]; pt__fmt_num(t, v); pt_buf_printf(d, "%s=%s\n", key, t); }
void pt_dump_field_bool(pt_dump *d, const char *key, int v) { pt_buf_printf(d, "%s=%s\n", key, v ? "true" : "false"); }
void pt_dump_field_str(pt_dump *d, const char *key, const char *v) {
    pt__puts(d, key); pt__putc(d, '=');
    for (; v && *v; v++) { if (*v == '\\') pt__puts(d, "\\\\"); else if (*v == '\n') pt__puts(d, "\\n"); else if (*v == '\r') pt__puts(d, "\\r"); else pt__putc(d, *v); }
    pt__putc(d, '\n');
}

/* ---- lines ---- */
void pt_lines_init(pt_lines *L) { memset(L, 0, sizeof *L); pt_w_init(&L->lines); pt_w_begin_array(&L->lines); }
void pt_lines_free(pt_lines *L) { pt_w_free(&L->lines); pt_buf_free(&L->text); }
void pt_line(pt_lines *L, const char *source, const char *rule, const char *fmt, ...) {
    pt_buf t; va_list ap; memset(&t, 0, sizeof t);
    va_start(ap, fmt); pt__vprintf(&t, fmt, ap); va_end(ap);
    if (L->n++) pt__putc(&L->text, '\n');
    pt_buf_add(&L->text, t.buf ? t.buf : "", t.len);
    pt_w_begin_object(&L->lines);
    if (source) pt_w_kstr(&L->lines, "source", source);
    pt_w_key(&L->lines, "text"); pt_w_strn(&L->lines, t.buf ? t.buf : "", t.len);
    if (rule) pt_w_kstr(&L->lines, "rule", rule);
    pt_w_end_object(&L->lines);
    pt_buf_free(&t);
}
void pt_w_lines(pt_w *w, const pt_lines *L) {
    pt_w_key(w, "text"); pt_w_strn(w, L->text.buf ? L->text.buf : "", L->text.len);
    pt_w_key(w, "lines"); pt__sep(w);
    pt_buf_add(&w->b, L->lines.b.buf, L->lines.b.len); pt__putc(&w->b, ']');
    if (L->lines.b.oom || L->text.oom) w->b.oom = 1;
}

#endif /* PLAYTRACE_IMPLEMENTATION_DONE */
#endif /* PLAYTRACE_IMPLEMENTATION */
