#include <stdint.h>
#include <test.h>

enum { CTYPE_INT = 0, CTYPE_FLOAT = 1, CTYPE_VOID = 2, CTYPE_STRUCT = 3 };
typedef struct CType {
  uint32_t tag;
  union {
    uintptr_t len;
    struct {
      struct CType *ptr;
      uintptr_t len;
    } agg;
  };
} CType;
typedef struct {
  CType *args;
  uint32_t args_len;
  CType ret;
} CFunc;
typedef struct {
  float a;
  float b;
} F2;
typedef struct {
  long a, b, c;
} Big;

int box64dl_init(void);
void *box64dl_dlopen(const char *path, int flags);
void *box64dl_sym_stub(void *handle, const char *name, CFunc cfunc);
int box64dl_close(void *handle);

static CType c_int(uintptr_t n) { return (CType){.tag = CTYPE_INT, .len = n}; }
static CType c_flt(uintptr_t n) {
  return (CType){.tag = CTYPE_FLOAT, .len = n};
}
static CType c_struct(CType *p, uintptr_t n) {
  return (CType){.tag = CTYPE_STRUCT, .agg = {p, n}};
}

static void *must_stub(void *h, const char *name, CFunc f) {
  void *p = box64dl_sym_stub(h, name, f);
  if (!p)
    FAIL("box64dl_sym_stub failed for %s\n", name);
  return p;
}

int main(void) {
  if (box64dl_init() != 0)
    FAIL("box64dl_init failed\n");
  void *h = box64dl_dlopen("./libguest.so", BOX64DL_RTLD_NOW);
  if (!h)
    FAIL("box64dl_dlopen failed\n");

  CType t_add[2] = {c_int(4), c_int(4)};
  int (*fn_add)(int, int) = must_stub(h, "add", (CFunc){t_add, 2, c_int(4)});
  if (fn_add(13, 29) != 42)
    FAIL("add failed\n");

  CType t_twice[1] = {c_flt(8)};
  double (*fn_twice)(double) =
      must_stub(h, "twice", (CFunc){t_twice, 1, c_flt(8)});
  if (fn_twice(1.75) != 3.5)
    FAIL("twice failed\n");

  CType t_sum10[10];
  for (int i = 0; i < 10; i++)
    t_sum10[i] = c_int(4);
  int (*fn_sum10)(int, int, int, int, int, int, int, int, int, int) =
      must_stub(h, "sum10", (CFunc){t_sum10, 10, c_int(4)});
  int s = fn_sum10(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
  if (s != 55)
    FAIL("sum10 got %d, want 55\n", s);

  CType f2_fields[2] = {c_flt(4), c_flt(4)};
  CType t_f2 = c_struct(f2_fields, 2);
  F2 (*fn_swap)(F2) = must_stub(h, "swap_f2", (CFunc){&t_f2, 1, t_f2});
  F2 r2 = fn_swap((F2){1.5f, 2.5f});
  if (r2.a != 2.5f || r2.b != 1.5f)
    FAIL("swap_f2 got (%f, %f)\n", r2.a, r2.b);

  CType big_fields[3] = {c_int(8), c_int(8), c_int(8)};
  CType t_big = c_struct(big_fields, 3);
  CType t_add_big[2] = {t_big, c_int(8)};
  Big (*fn_big)(Big, long) =
      must_stub(h, "add_big", (CFunc){t_add_big, 2, t_big});
  Big rb = fn_big((Big){10, 20, 30}, 5);
  if (rb.a != 15 || rb.b != 25 || rb.c != 35)
    FAIL("add_big got (%ld,%ld,%ld)\n", rb.a, rb.b, rb.c);

  box64dl_close(h);
  return 0;
}
