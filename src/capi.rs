use abi_plan::{ABI, CFunc, CallPlan, Register, abi_plan_gen};
use cinline::{c, cinclude, cmod};
use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;

use crate::backend::ccodegen::gen_stub_with_check;
use crate::backend::emit::{StubCache, box64dl_try_get_stub};
use crate::backend::exec::call_plan;
use crate::init;

pub(crate) struct LibHandle {
    pub(crate) raw: *mut c_void,
    pub(crate) stubs: Mutex<StubCache>,
}

impl LibHandle {
    fn new(raw: *mut c_void) -> Self {
        Self {
            raw,
            stubs: Mutex::new(StubCache::default()),
        }
    }
}

#[allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case
)]
#[path = "box64_bindings.rs"]
pub(crate) mod bindings;
use bindings::*;

cinclude! {
    #include "box64dl_cinclude.h"
    typedef struct Xmm { uint64_t lo; uint64_t hi; } Xmm;
    typedef struct Box64State {
        x64emu_t* emu;
        uint64_t* regs;
        Xmm* xmm;
    } Box64State;
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Xmm {
    pub lo: u64,
    pub hi: u64,
}

cmod! {
    #include <stddef.h>
    // 使用initial-exec的TLS模型保证它的offset是固定可计算的
    // 否则在热路径我们需要一次额外的函数调用
    __thread __attribute__((tls_model("initial-exec"))) Box64State box64_state;

    void init_box64_state(x64emu_t* emu) {
        box64_state.emu = emu;
        box64_state.regs = (uint64_t*)emu->regs;
        box64_state.xmm = (Xmm*)emu->xmm;
    }

    size_t emu_regs_offset(void) {
        return offsetof(x64emu_t, regs);
    }

    size_t emu_xmm_offset(void) {
        return offsetof(x64emu_t, xmm);
    }

    intptr_t box64_state_tp_offset(void) {
    #if defined(__loongarch__)
        uintptr_t tp;
        __asm__("move %0, $tp" : "=r"(tp));
        return (intptr_t)((uintptr_t)&box64_state - tp);
    #else
        return 0;
    #endif
    }

    void write_reg(x64emu_t* emu, uint32_t r, uint64_t v) {
        emu->regs[r].q[0] = v;
    }
    uint64_t read_reg(x64emu_t* emu, uint32_t r) {
        return emu->regs[r].q[0];
    }
    void write_xmm(x64emu_t* emu, uint32_t r, Xmm x) {
        uint32_t i = r - 10;
        emu->xmm[i].q[0] = x.lo;
        emu->xmm[i].q[1] = x.hi;
    }
    Xmm read_xmm(x64emu_t* emu, uint32_t r) {
        uint32_t i = r - 10;
        Xmm x = { emu->xmm[i].q[0], emu->xmm[i].q[1] };
        return x;
    }
}

unsafe extern "C" {
    pub(crate) fn init_box64_state(emu: *mut x64emu_t);
    pub(crate) fn box64_state_tp_offset() -> isize;
    pub(crate) fn emu_regs_offset() -> usize;
    pub(crate) fn emu_xmm_offset() -> usize;
    pub(crate) fn write_reg(emu: *mut x64emu_t, r: Register, v: u64);
    pub(crate) fn read_reg(emu: *mut x64emu_t, r: Register) -> u64;
    pub(crate) fn write_xmm(emu: *mut x64emu_t, r: Register, x: Xmm);
    pub(crate) fn read_xmm(emu: *mut x64emu_t, r: Register) -> Xmm;
    pub(crate) fn malloc(size: usize) -> *mut c_void;
    pub(crate) fn free(ptr: *mut c_void);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_init() -> i32 {
    match init() {
        Result::Ok(_) => 0,
        Err(e) => {
            eprintln!("{e}");
            -1
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_dlopen(path: *const c_char, flags: c_int) -> *mut c_void {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() {
            return std::ptr::null_mut();
        }
        let raw = my_dlopen(emu, path, flags);
        if raw.is_null() {
            return std::ptr::null_mut();
        }
        Box::into_raw(Box::new(LibHandle::new(raw))).cast()
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_sym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() || handle.is_null() {
            return std::ptr::null_mut();
        }
        let handle = &*(handle as *const LibHandle);
        my_dlsym(emu, handle.raw, name)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_sym_stub(
    handle: *mut c_void,
    name: *const c_char,
    cfunc: CFunc,
) -> *mut c_void {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() || handle.is_null() {
            return std::ptr::null_mut();
        }
        let handle = &*(handle as *const LibHandle);
        let func = my_dlsym(emu, handle.raw, name);
        if func.is_null() {
            return std::ptr::null_mut();
        }
        box64dl_try_get_stub(handle, func as usize, cfunc).0 as *mut c_void
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_close(handle: *mut c_void) -> c_int {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() || handle.is_null() {
            return -1;
        }
        // 触发StubCache回收
        let handle = Box::from_raw(handle as *mut LibHandle);
        my_dlclose(emu, handle.raw)
    }
}

// C代码生成的入口，C风格包装
#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_gen_stub(args: CFunc, func_name: *const c_char) -> *mut c_char {
    gen_stub_with_check(args, func_name).unwrap_or(std::ptr::null_mut())
}

// 运行时调用，性能较差
// 使用类似ffi的接口
#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_call_runtime(
    func: *mut c_void,
    args: CFunc,
    args_val: *mut c_void,
    ret_val: *mut c_void,
) -> i32 {
    let mut plan: CallPlan = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, args, &mut plan);
    if status != 0 {
        return status;
    }
    let ret = call_plan(func, &plan, args_val, ret_val);
    unsafe { free(plan.args.cast()) };
    ret
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_dynacall(emu: *mut c_void, addr: usize, no_alt: c_int) {
    unsafe { DynaCall(emu.cast(), addr, no_alt) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_call(func: *mut c_void) -> i32 {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() || func.is_null() {
            return -1;
        }
        DynaCall(emu, func as usize, 0);
        0
    }
}

// 下面函数用于代码生成时直接操作状态

// 获取当前线程的 x64emu_t*
#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_get_thread_emu() -> *mut c_void {
    unsafe { thread_get_emu().cast() }
}

// 获取通用寄存器堆 (reg64_t regs[16])
#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_get_thread_reg() -> *mut u64 {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() {
            return std::ptr::null_mut();
        }
        let p = c! { (emu: *mut x64emu_t) -> *mut u64
            return (u64*)emu->regs;
        };
        p
    }
}

// 获取xmm寄存器堆 (sse_regs_t xmm[16])
#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_get_thread_reg_xmm() -> *mut Xmm {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() {
            return std::ptr::null_mut();
        }
        let p = c! { (emu: *mut x64emu_t) -> usize
            return (uintptr_t)emu->xmm;
        };
        p as *mut Xmm
    }
}
