# Libbox64dl

`Libbox64dl` lets you load and call an x64 `.so` from inside the host process,
even when the host itself is not x86_64. It builds on box64 for dynamic
loading and emulation.

## use

Build (requires the `ya_c_inline` repository alongside this one):

```bash
cargo build
cargo build --release
```

The Rust and box64 builds follow the same Cargo profile.  
Artifacts:

```text
target/debug/liblibbox64dl.so
target/release/liblibbox64dl.so
```

C programs can link with `-llibbox64dl`.

Run tests:

```bash
cargo run-test
cargo run-test --release
```

Patches in `patch/` are applied in filename order to a temporary copy of the pinned box64 submodule. `third_party/box64` is not modified.

## Host callbacks

Include `src/box64dl.h` with the matching `abi-plan/src` on the include path.
After `box64dl_init()`, register a native function before passing its **original
address** to x64 code. Both registration functions return `0` on success or `-1`
on failure. The first registration for an address wins, even across library
handles. Keep the function and any compiled wrapper loaded for the process lifetime.

- `box64dl_callback(func, cfunc)` generates and registers a LoongArch64 wrapper at runtime.
- `box64dl_gen_wrapper(cfunc)` returns a C function body or `NULL`. Call `free()`
  on the string. The enclosing wrapper supplies `emu`, the typed function pointer
  `fn` cast from `fnc`, typed locals `__arg0`, `__arg1`, etc., and `__ret` for
  non-void returns. The body needs the Box64 emulator layout from `src/box64dl_cinclude.h`.
- `box64dl_register_callback(func, wrapper)` registers that compiled wrapper at startup.

## Finished
- Library-mode initialization path
- int,float,double,pointer
- call from C
- the ability of generating C stub(not fully generator)
- struct,union,array
- function pointer(call)
- JIT support
- function pointer(callback)

## Goal
- `dlopen` / `dlsym` / `dlclose` style API for x64 shared libraries
