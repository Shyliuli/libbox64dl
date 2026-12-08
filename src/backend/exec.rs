use abi_plan::{CallPlan, Register, X64Register};
use std::ffi::c_void;

use super::{CallBackend, align_down, is_xmm, lower_call};
use crate::X64Func;
use crate::bindings::{DynaCall, thread_get_emu, x64emu_t};
use crate::capi::{Xmm, read_reg, read_xmm, write_reg, write_xmm};

// 后端:直接执行，作为解释器
struct ExecBackend {
    emu: *mut x64emu_t,
    func: X64Func,
    vals: *const *const u8,
    ret_val: *mut u8,
    old_sp: u64,
    sp: u64,
}

impl CallBackend for ExecBackend {
    fn alloc_stack(&mut self, size: u64) {
        self.old_sp = unsafe { read_reg(self.emu, X64Register::Rsp.into()) };
        self.sp = align_down(self.old_sp - size, 16);
        unsafe { write_reg(self.emu, X64Register::Rsp.into(), self.sp) };
    }
    fn restore_stack(&mut self) {
        unsafe { write_reg(self.emu, X64Register::Rsp.into(), self.old_sp) };
    }
    fn setup_sret(&mut self) {
        assert!(!self.ret_val.is_null());
        unsafe { write_reg(self.emu, X64Register::Rdi.into(), self.ret_val as u64) };
    }
    fn arg_to_stack(&mut self, idx: usize, offset: usize, size: usize) {
        let dst = (self.sp as usize + offset) as *mut u8;
        unsafe { std::ptr::copy_nonoverlapping(*self.vals.add(idx), dst, size) };
    }
    fn arg_to_reg(&mut self, idx: usize, reg: Register, byte_off: usize, size: usize) {
        let mut v = 0u64;
        unsafe {
            std::ptr::copy_nonoverlapping(
                (*self.vals.add(idx)).add(byte_off),
                (&raw mut v).cast(),
                size,
            );
            if is_xmm(reg) {
                write_xmm(self.emu, reg, Xmm { lo: v, hi: 0 });
            } else {
                write_reg(self.emu, reg, v);
            }
        }
    }
    fn call(&mut self) {
        unsafe { DynaCall(self.emu, self.func.as_addr(), 0) };
    }
    fn ret_from_reg(&mut self, reg: Register, byte_off: usize, size: usize) {
        assert!(!self.ret_val.is_null());
        let v = unsafe {
            if is_xmm(reg) {
                read_xmm(self.emu, reg).lo
            } else {
                read_reg(self.emu, reg)
            }
        };
        unsafe {
            std::ptr::copy_nonoverlapping((&raw const v).cast(), self.ret_val.add(byte_off), size)
        };
    }
}

// args_val: void**，每项指向一个参数值；ret_val: 指向返回值缓冲区
pub(crate) fn call_plan(
    func: X64Func,
    plan: &CallPlan,
    args_val: *mut c_void,
    ret_val: *mut c_void,
) -> i32 {
    let emu = unsafe { thread_get_emu() };
    if emu.is_null() || func.is_null() {
        return -1;
    }
    let args = if plan.args_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(plan.args, plan.args_len) }
    };
    let vals = args_val as *const *const u8;
    let mut b = ExecBackend {
        emu,
        func,
        vals,
        ret_val: ret_val.cast(),
        old_sp: 0,
        sp: 0,
    };
    lower_call(plan, args, &mut b);
    0
}
