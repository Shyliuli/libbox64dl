use abi_plan::{CFunc, CallPlan, Register, abi_plan_gen};
use cinline::{c, cinclude, cmod};
use std::ffi::{c_char, c_int, c_void};

use crate::backend::ccodegen::gen_stub_with_check;
use crate::backend::exec::call_plan;
use crate::init;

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
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Xmm {
    pub lo: u64,
    pub hi: u64,
}

cmod! {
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
        my_dlopen(emu, path, flags)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_sym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() {
            return std::ptr::null_mut();
        }
        my_dlsym(emu, handle, name)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_close(handle: *mut c_void) -> c_int {
    unsafe {
        let emu = thread_get_emu();
        if emu.is_null() {
            return -1;
        }
        my_dlclose(emu, handle)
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
    let status = abi_plan_gen(args, &mut plan);
    if status != 0 {
        return status;
    }
    let ret = call_plan(func, &plan, args_val, ret_val);
    unsafe { free(plan.args.cast()) };
    ret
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

// 下面三个函数用于代码生成时直接操作状态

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
