/* Mobile smoke test of the built native library (workflow mobile-builds.yml): loads it with
 * dlopen as a host app does, then through the C ABI
 *   1. se_version;
 *   2. documents index: create, add, commit, search (one hit asserted);
 *   3. semantic: se_sss_vectors_info on the test set (dev/semantic-test-library) - keyed;
 *      se_sss_open on it: prints SEMANTIC_OPEN ok, or error with se_sss_last_error. Not asserted:
 *      ONNX Runtime is declared for desktop targets only, so on Android / iOS the open stops at
 *      loading the embedding runtime (BackendUnavailable) - the line says which.
 * Usage: smoke <library> <scratch dir> [<vectors dir>]. Exit 0 = every assertion held. */
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef const char *(*str_fn)(void);
typedef void *(*docs_create_fn)(const uint8_t *, size_t, const uint8_t *, size_t);
typedef void *(*writer_open_fn)(const void *, uint64_t, uint32_t);
typedef int64_t (*writer_add_fn)(void *, const uint8_t *, size_t);
typedef int32_t (*writer_commit_fn)(void *, const uint8_t *, size_t);
typedef void (*free_fn)(void *);
typedef void *(*docs_search_fn)(const void *, const uint8_t *, size_t, const uint8_t *, size_t, const void *);
typedef uint64_t (*count_fn)(const void *);
typedef uint64_t (*addresses_fn)(const void *, uint64_t *);
typedef char *(*path_fn)(const uint8_t *, size_t);
typedef void *(*sss_open_fn)(const uint8_t *, size_t);

static void *lib;

static void *sym(const char *name) {
  void *p = dlsym(lib, name);
  if (!p) { printf("FAIL: no symbol %s: %s\n", name, dlerror()); exit(1); }
  return p;
}

static const char *last_error(void) {
  const char *e = ((str_fn)sym("se_last_error"))();
  return e ? e : "(none)";
}

#define CHECK(cond, what) do { if (!(cond)) { printf("FAIL: %s: %s\n", what, last_error()); return 1; } \
  printf("ok: %s\n", what); } while (0)
#define S(s) (const uint8_t *)(s), strlen(s)

int main(int argc, char **argv) {
  if (argc < 3) { printf("usage: smoke <library> <scratch dir> [<vectors dir>]\n"); return 2; }
  lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
  if (!lib) { printf("FAIL: dlopen %s: %s\n", argv[1], dlerror()); return 1; }
  printf("ok: dlopen %s\n", argv[1]);
  const char *version = ((str_fn)sym("se_version"))();
  CHECK(version && *version, "se_version");
  printf("version: %s\n", version);

  /* Documents index: the C ABI test's schema (dev/engine-tests/ffi/common). */
  char dir[4096];
  snprintf(dir, sizeof dir, "%s/docs", argv[2]);
  const char *spec = "{\"fields\":[{\"name\":\"id\",\"type\":\"u64\",\"indexed\":true,\"fast\":true},"
                     "{\"name\":\"ord\",\"type\":\"u64\",\"fast\":true},"
                     "{\"name\":\"words\",\"type\":\"text\",\"indexed\":true,\"positions\":true}],"
                     "\"roles\":{\"key\":\"id\",\"sort\":\"ord\"}}";
  void *index = ((docs_create_fn)sym("se_docs_create"))(S(dir), S(spec));
  CHECK(index, "se_docs_create");
  void *writer = ((writer_open_fn)sym("se_docs_writer_open"))(index, 20000000, 1);
  CHECK(writer, "se_docs_writer_open");
  const char *docs = "[{\"id\":1,\"ord\":10,\"words\":{\"tokens\":[{\"text\":\"alpha\"},{\"text\":\"beta\"}]}},"
                     "{\"id\":2,\"ord\":20,\"words\":{\"tokens\":[{\"text\":\"gamma\"}]}},"
                     "{\"id\":3,\"ord\":30,\"words\":{\"tokens\":[{\"text\":\"beta\"}]}}]";
  CHECK(((writer_add_fn)sym("se_docs_writer_add"))(writer, S(docs)) == 3, "se_docs_writer_add 3 docs");
  CHECK(((writer_commit_fn)sym("se_docs_writer_commit"))(writer, S("p1")) == 0, "se_docs_writer_commit");
  ((free_fn)sym("se_docs_writer_close"))(writer);
  const char *query = "{\"type\":\"term\",\"field\":\"words\",\"value\":\"beta\"}";
  void *m = ((docs_search_fn)sym("se_docs_search"))(index, S(query), (const uint8_t *)"", 0, NULL);
  CHECK(m, "se_docs_search");
  uint64_t n = ((count_fn)sym("se_docs_matches_count"))(m);
  printf("hits: %llu\n", (unsigned long long)n);
  CHECK(n == 2, "search 'beta' -> 2 hits");
  ((free_fn)sym("se_docs_matches_free"))(m);
  ((free_fn)sym("se_docs_close"))(index);

  if (argc > 3) {
    const char *vectors = argv[3];
    char *info = ((path_fn)sym("se_sss_vectors_info"))(S(vectors));
    if (!info) {
      const char *e = ((str_fn)sym("se_sss_last_error"))();
      printf("FAIL: se_sss_vectors_info: %s\n", e ? e : last_error());
      return 1;
    }
    printf("vectors_info: %s\n", info);
    CHECK(strstr(info, "\"format\":\"keyed\"") != NULL, "test set is keyed");
    ((free_fn)sym("se_string_free"))(info);

    char request[4352];
    snprintf(request, sizeof request, "{\"vectors_dir\":\"%s\"}", vectors);
    void *engine = ((sss_open_fn)sym("se_sss_open"))(S(request));
    if (engine) {
      printf("SEMANTIC_OPEN ok\n");
      char *si = ((char *(*)(const void *))sym("se_sss_info"))(engine);
      if (si) { printf("sss_info: %s\n", si); ((free_fn)sym("se_string_free"))(si); }
      ((free_fn)sym("se_sss_close"))(engine);
    } else {
      const char *e = ((str_fn)sym("se_sss_last_error"))();
      printf("SEMANTIC_OPEN error %s\n", e ? e : last_error());
    }
  }
  printf("SMOKE PASS\n");
  return 0;
}
