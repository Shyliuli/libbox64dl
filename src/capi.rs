use abi_plan::{ABI, CFunc, CallPlan, Register, abi_plan_gen};
use cinline::{c, cinclude, cmod};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Mutex;
use crate::bindings::*;
use crate::bridge::{self, Wrapper};
use crate::call::emit::{Stubs, box64dl_try_get_stub};
use crate::call::exec::call_plan;
use crate::{NativeFunc, X64Func, gen_stub, gen_wrapper, init};

pub(crate) struct LibHandle {
    pub(crate) raw: *mut c_void,
    pub(crate) stubs: Mutex<Stubs>,
}

impl LibHandle {
    fn new(raw: *mut c_void) -> Self {
        Self {
            raw,
            stubs: Mutex::new(Stubs::default()),
        }
    }
}

cinclude! {
    #include "box64dl_cinclude.h"
    typedef struct Xmm { u64 lo; u64 hi; } Xmm;
    typedef struct Box64State {
        x64emu_t* emu;
        u64* regs;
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
    usize offset_of_box64_state;
    void init_box64_state_offset(void) {
        offset_of_box64_state = (usize)&box64_state - (usize)__builtin_thread_pointer();
    }

    void init_box64_state(x64emu_t* emu) {
        box64_state.emu = emu;
        box64_state.regs = (u64*)emu->regs;
        box64_state.xmm = (Xmm*)emu->xmm;
    }

    size_t emu_regs_offset(void) {
        return offsetof(x64emu_t, regs);
    }

    size_t emu_xmm_offset(void) {
        return offsetof(x64emu_t, xmm);
    }
    void write_reg(x64emu_t* emu, uint32_t r, u64 v) {
        emu->regs[r].q[0] = v;
    }
    u64 read_reg(x64emu_t* emu, uint32_t r) {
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
    pub(crate) fn init_box64_state_offset();
    pub(crate) fn init_box64_state(emu: *mut x64emu_t);
    pub(crate) fn emu_regs_offset() -> usize;
    pub(crate) fn emu_xmm_offset() -> usize;
    pub(crate) fn write_reg(emu: *mut x64emu_t, r: Register, v: u64);
    pub(crate) fn read_reg(emu: *mut x64emu_t, r: Register) -> u64;
    pub(crate) fn write_xmm(emu: *mut x64emu_t, r: Register, x: Xmm);
    pub(crate) fn read_xmm(emu: *mut x64emu_t, r: Register) -> Xmm;
    fn malloc(size: usize) -> *mut c_void;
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
unsafe extern "C" fn box64dl_dlsym(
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
        box64dl_try_get_stub(handle, X64Func::from_ptr(func), cfunc).as_ptr()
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

fn code_string(code: anyhow::Result<String>) -> *mut c_char {
    let Ok(code) = code else {
        return std::ptr::null_mut();
    };
    let ptr = unsafe { malloc(code.len() + 1) }.cast::<c_char>();
    if ptr.is_null() {
        return ptr;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast(), code.len());
        *ptr.add(code.len()) = 0;
    }
    ptr
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_gen_stub(args: CFunc, func_name: *const c_char) -> *mut c_char {
    if func_name.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(name) = unsafe { CStr::from_ptr(func_name) }.to_str() else {
        return std::ptr::null_mut();
    };
    code_string(unsafe { gen_stub(args, name) })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_gen_wrapper(cfunc: CFunc) -> *mut c_char {
    code_string(unsafe { gen_wrapper(cfunc) })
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
    call_plan(X64Func::from_ptr(func), &plan, args_val, ret_val)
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

fn register_callback(func: *mut c_void, wrapper: Wrapper) -> c_int {
    match bridge::register(NativeFunc::from_ptr(func), wrapper) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("box64dl: failed to register callback {func:p}: {err:#}");
            -1
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_callback(func: *mut c_void, cfunc: CFunc) -> c_int {
    register_callback(func, Wrapper::Jit(cfunc))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn box64dl_register_callback(func: *mut c_void, wrapper: wrapper_t) -> c_int {
    register_callback(func, Wrapper::Compiled(wrapper))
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
            return (usize)emu->xmm;
        };
        p as *mut Xmm
    }
}
