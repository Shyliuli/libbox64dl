# ifndef TEST_H_
# define TEST_H_
#include<stdio.h>
#include<stdlib.h>
#include <stdint.h>

enum { CTYPE_INT, CTYPE_FLOAT, CTYPE_VOID, CTYPE_STRUCT, CTYPE_ARRAY, CTYPE_UNION };
typedef struct CType {
    uint32_t tag;
    union {
        struct { uintptr_t len; _Bool signed_; } int_;
        uintptr_t len;
        struct { struct CType *ptr; uintptr_t len; } agg;
    };
} CType;
typedef struct { CType *args; uint32_t args_len; CType ret; } CFunc;

static inline CType c_int(uintptr_t size) {
    return (CType){ .tag = CTYPE_INT, .int_ = {size, 1} };
}
static inline CType c_flt(uintptr_t size) {
    return (CType){ .tag = CTYPE_FLOAT, .len = size };
}

int box64dl_init(void);
void *box64dl_get_thread_emu(void);
void *my_dlopen(void *emu, const char *path, int flags);
void *my_dlsym(void *emu, void *handle, const char *name);
int my_dlclose(void *emu, void *handle);

// TODO: 拓展测试框架
#define eprintf(...) fprintf(stderr, __VA_ARGS__)
#define FAIL(...) do { eprintf(__VA_ARGS__); exit(-1); } while (0)
#define BOX64DL_RTLD_NOW 2
#define BOX64DL_RTLD_GLOBAL 0x100

# endif
