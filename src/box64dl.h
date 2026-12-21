#ifndef BOX64DL_H
#define BOX64DL_H

#include "abi_plan.h"

typedef struct x64emu_s x64emu_t;
typedef void (*wrapper_t)(x64emu_t *emu, uintptr_t fnc);

int box64dl_init(void);
int box64dl_callback(void *func, CFunc cfunc);
char *box64dl_gen_wrapper(CFunc cfunc);
int box64dl_register_callback(void *func, wrapper_t wrapper);

#endif
