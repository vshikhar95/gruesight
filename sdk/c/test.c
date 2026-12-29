/* Unit tests for playtrace.h:  cc -std=c99 -Wall -Wextra -I sdk/c sdk/c/test.c -o test && ./test */
#define PLAYTRACE_IMPLEMENTATION
#include "playtrace.h"
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static int checks, failures;
#define CHECK(c) do { checks++; if (!(c)) { failures++; fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); } } while (0)
#define CHECK_STR(got, want) do { checks++; if (strcmp((got), (want))) { failures++; fprintf(stderr, "FAIL %s:%d: got [%s] want [%s]\n", __FILE__, __LINE__, (got), (want)); } } while (0)

static void test_writer(void) {
    pt_w w; pt_w_init(&w);
    pt_w_begin_object(&w);
    pt_w_kint(&w, "id", 30);
    pt_w_kint(&w, "min", INT64_MIN);
    pt_w_kint(&w, "max", INT64_MAX);
    pt_w_knum(&w, "t", 0.1);
    pt_w_knum(&w, "big", 1e300);
    pt_w_knum(&w, "nan", (double)NAN);
    pt_w_kbool(&w, "b", 1);
    pt_w_key(&w, "n"); pt_w_null(&w);
    pt_w_key(&w, "empty_a"); pt_w_begin_array(&w); pt_w_end_array(&w);
    pt_w_key(&w, "empty_o"); pt_w_begin_object(&w); pt_w_end_object(&w);
    pt_w_key(&w, "nest"); pt_w_begin_array(&w); pt_w_int(&w, 1); pt_w_begin_object(&w); pt_w_kstr(&w, "k", "v"); pt_w_end_object(&w); pt_w_str(&w, NULL); pt_w_end_array(&w);
    pt_w_end_object(&w);
    CHECK_STR(w.b.buf, "{\"id\":30,\"min\":-9223372036854775808,\"max\":9223372036854775807,\"t\":0.10000000000000001,\"big\":1.0000000000000001e+300,"
                       "\"nan\":null,\"b\":true,\"n\":null,\"empty_a\":[],\"empty_o\":{},\"nest\":[1,{\"k\":\"v\"},null]}");
    pt_w_reset(&w);
    pt_w_begin_array(&w); pt_w_int(&w, 7); pt_w_num(&w, 2.0); pt_w_end_array(&w);
    CHECK_STR(w.b.buf, "[7,2]"); /* a double 2.0 is "2": ints must go through pt_w_int, the writer never adds ".0" */
    pt_w_reset(&w);
    pt_w_str(&w, "q\"b\\s/ \n\r\t\b\f\x01\x1f\x7f \xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80");
    CHECK_STR(w.b.buf, "\"q\\\"b\\\\s/ \\n\\r\\t\\b\\f\\u0001\\u001f\x7f \xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80\"");
    pt_w_reset(&w);
    pt_w_str(&w, "a\xff" "b\xc3" "c\xed\xa0\x80" "d\xc0\xaf"); /* lone byte, truncated, surrogate, overlong -> U+FFFD each byte */
    CHECK_STR(w.b.buf, "\"a\xef\xbf\xbd" "b\xef\xbf\xbd" "c\xef\xbf\xbd\xef\xbf\xbd\xef\xbf\xbd" "d\xef\xbf\xbd\xef\xbf\xbd\"");
    pt_w_reset(&w);
    pt_w_begin_object(&w); pt_w_key(&w, "s"); pt_w_strf(&w, "%d-%s", 5, "x"); pt_w_end_object(&w);
    CHECK_STR(w.b.buf, "{\"s\":\"5-x\"}");
    pt_w_free(&w);
}

static void test_parser(void) {
    const char *err = NULL; const char *src =
        "{\"id\":3,\"op\":\"step\",\"buttons\":[\"up\",\"down\"],\"frames\":5,\"f\":30.0,\"e\":1e2,\"neg\":-7,\"t\":true,\"n\":null,"
        "\"s\":\"a\\n\\u00e9\\ud83d\\ude00\\\"\",\"o\":{\"x\":{\"y\":[1,2,[3]]}},\"big\":99999999999999999999} \r\n";
    pt_val *v = pt_parse(src, strlen(src), &err);
    CHECK(v != NULL);
    if (v) {
        CHECK(pt_typeof(v) == PT_OBJ);
        CHECK(pt_as_int(pt_get(v, "id"), -1) == 3);
        CHECK_STR(pt_as_str(pt_get(v, "op")), "step");
        CHECK(pt_arr_len(pt_get(v, "buttons")) == 2);
        CHECK_STR(pt_as_str(pt_arr_at(pt_get(v, "buttons"), 1)), "down");
        CHECK(pt_arr_at(pt_get(v, "buttons"), 2) == NULL);
        CHECK(pt_is_int(pt_get(v, "frames")));
        CHECK(!pt_is_int(pt_get(v, "f")) && pt_as_num(pt_get(v, "f"), 0) == 30.0); /* 30.0 is not an integer */
        CHECK(!pt_is_int(pt_get(v, "e")) && pt_as_num(pt_get(v, "e"), 0) == 100.0);
        CHECK(pt_as_int(pt_get(v, "neg"), 0) == -7);
        CHECK(pt_as_int(pt_get(v, "f"), 42) == 42);
        CHECK(pt_as_bool(pt_get(v, "t"), 0) == 1);
        CHECK(pt_typeof(pt_get(v, "n")) == PT_NULL && pt_get(v, "n") != NULL);
        CHECK_STR(pt_as_str(pt_get(v, "s")), "a\n\xc3\xa9\xf0\x9f\x98\x80\"");
        CHECK(pt_arr_len(pt_get(pt_get(pt_get(v, "o"), "x"), "y")) == 3);
        CHECK(pt_as_int(pt_arr_at(pt_arr_at(pt_get(pt_get(pt_get(v, "o"), "x"), "y"), 2), 0), 0) == 3);
        CHECK(!pt_is_int(pt_get(v, "big"))); /* does not fit int64 */
        CHECK(pt_get(v, "missing") == NULL && pt_as_int(pt_get(v, "missing"), 9) == 9 && pt_as_str(NULL) == NULL);
        CHECK_STR(pt_obj_key(v, 1), "op");
        { int64_t x = 0; CHECK(pt_get_int(v, "frames", &x) && x == 5); CHECK(!pt_get_int(v, "f", &x)); }
        { static const char *names[] = {"up", "down", "left"}; unsigned m = 0;
          CHECK(pt_buttons_mask(pt_get(v, "buttons"), names, 3, &m) == 0 && m == 3);
          CHECK(pt_buttons_mask(NULL, names, 3, &m) == 0 && m == 0);
          CHECK(pt_buttons_mask(pt_get(v, "s"), names, 3, &m) == -1); }
        pt_free(v);
    }
    { static const char *names[] = {"up"}; unsigned m; pt_val *a = pt_parse("[\"up\",\"jump\"]", 13, NULL);
      CHECK(a && pt_buttons_mask(a, names, 1, &m) == -1); pt_free(a);
      a = pt_parse("[3]", 3, NULL); CHECK(a && pt_buttons_mask(a, names, 1, &m) == -1); pt_free(a); }
    {   /* well-formed */
        static const char *ok[] = {"{}", "[]", " [ 1 , 2 ] ", "0", "-0", "-1.5e-3", "\"\"", "true", "{\"a\":{}}", "[[]]", "\"\\u0041\"", "1E+2"};
        size_t i;
        for (i = 0; i < sizeof ok / sizeof *ok; i++) { pt_val *p = pt_parse(ok[i], strlen(ok[i]), &err); CHECK(p != NULL); if (!p) fprintf(stderr, "  rejected: %s\n", ok[i]); pt_free(p); }
    }
    {   /* malformed: all must be rejected, none may crash or leak (run under -fsanitize to see leaks) */
        static const char *bad[] = {"", "   ", "{", "}", "[", "{\"a\"", "{\"a\":", "{\"a\":}", "{\"a\" 1}", "{a:1}", "{\"a\":1,}", "[1,]", "[,1]", "[1 2]",
            "{\"a\":1}x", "{} {}", "01", "-", "1.", ".5", "+1", "1e", "0x10", "nul", "tru", "True", "NaN", "\"abc", "\"a\nb\"", "\"\\x\"",
            "\"\\u12\"", "\"\\u12G4\"", "\"\\ud800\"", "\"\\udc00\"", "\"\\ud800\\u0041\"", "\"\\u0000\"", "'a'", "{\"a\":1 \"b\":2}", "[1}", "{\"a\":1]",
            "123456789012345678901234567890123456789012345678901234567890123456789"};
        size_t i;
        for (i = 0; i < sizeof bad / sizeof *bad; i++) {
            const char *e = NULL; pt_val *p = pt_parse(bad[i], strlen(bad[i]), &e);
            CHECK(p == NULL && e != NULL);
            if (p) { fprintf(stderr, "  accepted: %s\n", bad[i]); pt_free(p); }
        }
        { char deep[200]; int n; for (n = 0; n < 100; n++) deep[n] = '['; for (n = 0; n < 100; n++) deep[100 + n] = ']';
          CHECK(pt_parse(deep, 200, &err) == NULL); /* nested deeper than 64 */
          CHECK(pt_parse(deep + 40, 120, &err) != NULL); /* 60 deep is fine */ }
    }
}

static void test_fnv_and_dump(void) {
    char h[17]; pt_dump d; memset(&d, 0, sizeof d);
    CHECK(pt_fnv64("", 0) == 0xcbf29ce484222325ULL);
    CHECK(pt_fnv64("a", 1) == 0xaf63dc4c8601ec8cULL);
    CHECK(pt_fnv64("foobar", 6) == 0x85944171f73967e8ULL);
    pt_fnv1a64("foobar", 6, h); CHECK_STR(h, "85944171f73967e8");
    pt_fnv1a64("", 0, h); CHECK_STR(h, "cbf29ce484222325");
    CHECK(pt_fnv64_update(pt_fnv64("foo", 3), "bar", 3) == pt_fnv64("foobar", 6)); /* incremental == one shot */
    pt_dump_begin(&d);
    pt_dump_field_int(&d, "tick", 12);
    pt_dump_field_num(&d, "x", 0.1);
    pt_dump_field_bool(&d, "alive", 1);
    pt_dump_field_str(&d, "name", "a\\b\nc");
    pt_dump_end(&d);
    CHECK_STR(d.buf, "tick=12\nx=0.10000000000000001\nalive=true\nname=a\\\\b\\nc\n");
    pt_dump_hash(&d, h);
    { char h2[17]; pt_fnv1a64(d.buf, d.len, h2); CHECK_STR(h, h2); }
    pt_dump_begin(&d); CHECK(d.len == 0); /* begin resets, so one buffer can be reused */
    pt_buf_free(&d);
}

static void test_lines(void) {
    pt_lines L; pt_w w; pt_w_init(&w); pt_lines_init(&L);
    pt_line(&L, PT_GAME, NULL, "count %d", 3);
    pt_line(&L, PT_DERIVED, "n % 2", "odd");
    pt_line(&L, NULL, NULL, "plain");
    pt_w_begin_object(&w); pt_w_lines(&w, &L); pt_w_end_object(&w);
    CHECK_STR(w.b.buf, "{\"text\":\"count 3\\nodd\\nplain\",\"lines\":[{\"source\":\"game\",\"text\":\"count 3\"},"
                       "{\"source\":\"derived\",\"text\":\"odd\",\"rule\":\"n % 2\"},{\"text\":\"plain\"}]}");
    pt_lines_free(&L); pt_w_free(&w);
}

/* pt_protect_stdout: fd 1 is a pipe standing for the protocol pipe, fd 2 another for stderr. After the call
 * a printf from "game code" must land in the stderr pipe and the protocol line in the original stdout pipe. */
static void test_protect_stdout(void) {
    int out_p[2], err_p[2], save1, save2; char got_out[64] = {0}, got_err[64] = {0}; ssize_t n;
    CHECK(pipe(out_p) == 0 && pipe(err_p) == 0);
    fflush(stdout); fflush(stderr);
    save1 = dup(1); save2 = dup(2);
    dup2(out_p[1], 1); dup2(err_p[1], 2);
    CHECK(pt_protect_stdout() == 0);
    printf("game says hi\n"); puts("so does puts"); fflush(stdout);
    CHECK(pt_write_line("{\"protocol\":true}", 17) == 0);
    dup2(save1, 1); dup2(save2, 2); close(save1); close(save2);
    close(out_p[1]); close(err_p[1]);
    n = read(out_p[0], got_out, sizeof got_out - 1); CHECK(n > 0);
    n = read(err_p[0], got_err, sizeof got_err - 1); CHECK(n > 0);
    CHECK_STR(got_out, "{\"protocol\":true}\n");
    CHECK_STR(got_err, "game says hi\nso does puts\n");
    close(out_p[0]); close(err_p[0]);
}

int main(void) {
    test_writer(); test_parser(); test_fnv_and_dump(); test_lines(); test_protect_stdout();
    printf("%d checks passed, %d failed\n", checks - failures, failures);
    return failures ? 1 : 0;
}
