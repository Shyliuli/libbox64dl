use abi_plan::{CallPlan, X64Register};
use std::ffi::c_void;

use super::{CallBackend, is_xmm, lower_call};
use crate::align::align_down;
use crate::X64Func;
use crate::bindings::{DynaCall, thread_get_emu, x64emu_t};
use crate::capi::{read_reg, read_xmm, write_reg, write_xmm};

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
    fn arg_to_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize) {
        unsafe {
            let src = (*self.vals.add(idx)).add(byte_off);
            if is_xmm(reg) {
                let mut x = read_xmm(self.emu, reg.into());
                std::ptr::copy_nonoverlapping(src, (&raw mut x.lo).cast(), size);
                write_xmm(self.emu, reg.into(), x);
            } else {
                let mut v = read_reg(self.emu, reg.into());
                std::ptr::copy_nonoverlapping(src, (&raw mut v).cast(), size);
                write_reg(self.emu, reg.into(), v);
            }
        }
    }
    fn call(&mut self) {
        unsafe { DynaCall(self.emu, self.func.as_addr(), 0) };
    }
    fn ret_from_reg(&mut self, reg: X64Register, byte_off: usize, size: usize) {
        assert!(!self.ret_val.is_null());
        let v = unsafe {
            if is_xmm(reg) {
                read_xmm(self.emu, reg.into()).lo
            } else {
                read_reg(self.emu, reg.into())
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
    let vals = args_val as *const *const u8;
    let mut b = ExecBackend {
        emu,
        func,
        vals,
        ret_val: ret_val.cast(),
        old_sp: 0,
        sp: 0,
    };
    lower_call(plan, &mut b);
    0
}
