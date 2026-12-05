use abi_plan::{ABI, CFunc, CallPlan, Register, X64Register, abi_plan_gen};
use anyhow::{Result, bail, ensure};
use std::ffi::{CStr, c_char};
use std::fmt::Write;

use super::{CallBackend, is_xmm, lower_call};
use crate::capi::{free, malloc};

// 生成函数体，不负责生成函数声明
// 函数声明我们假设为RetType stub_name(Type0 __arg0,Type1 __arg1,....)
// 我们假设有一个缓存的thread local的结构 Box64State box64_state
// 假设有align_down等辅助函数在头文件定义，RSP等宏定义,u64等类型...
// 我们假设有全局初始化的变量(通过sym) __func_name_sym
// 其中:struct Box64State {
//     emu: *mut x64emu_t,
//     regs: *mut u64,
//     xmm: *mut Xmm,
// }
struct CCodegenBackend {
    func: String,
    func_name: String,
}

impl CallBackend for CCodegenBackend {
    fn alloc_stack(&mut self, size: u64) {
        writeln!(
            self.func,
            "uint64_t __old_sp = box64_state.regs[RSP];\n\
             uint64_t __sp = align_down(__old_sp - {size}, 16);\n\
             box64_state.regs[RSP] = __sp;"
        )
        .expect("writeln error!");
    }
    fn restore_stack(&mut self) {
        writeln!(self.func, "box64_state.regs[RSP] = __old_sp;").expect("writeln error!");
    }
    fn setup_sret(&mut self) {
        writeln!(self.func, "box64_state.regs[RDI] = (u64)&__ret;").expect("writeln error!");
    }
    fn arg_to_stack(&mut self, idx: usize, offset: usize, size: usize) {
        writeln!(
            self.func,
            "memcpy((void*)(__sp + {offset}), &__arg{idx}, {size});"
        )
        .expect("writeln error!");
    }
    fn arg_to_reg(&mut self, idx: usize, reg: Register, byte_off: usize, size: usize) {
        if is_xmm(reg) {
            let i = reg - (X64Register::Xmm0 as u32);
            writeln!(
                self.func,
                "box64_state.xmm[{i}].hi = 0;\n\
                 box64_state.xmm[{i}].lo = 0;\n\
                 memcpy(&box64_state.xmm[{i}].lo, (const char*)&__arg{idx} + {byte_off}, {size});"
            )
            .expect("writeln error!");
        } else {
            let r = reg as u32;
            writeln!(
                self.func,
                "box64_state.regs[{r}] = 0;\n\
                 memcpy(&box64_state.regs[{r}], (const char*)&__arg{idx} + {byte_off}, {size});"
            )
            .expect("writeln error!");
        }
    }
    fn call(&mut self) {
        writeln!(
            self.func,
            "box64dl_dynacall(box64_state.emu, (uintptr_t)__{}_sym, 0);",
            self.func_name
        )
        .expect("writeln error!");
    }
    fn ret_from_reg(&mut self, reg: Register, byte_off: usize, size: usize) {
        if is_xmm(reg) {
            let i = reg - (X64Register::Xmm0 as u32);
            writeln!(
                self.func,
                "memcpy((char*)&__ret + {byte_off}, &box64_state.xmm[{i}].lo, {size});"
            )
            .unwrap();
        } else {
            let r = reg as u32;
            writeln!(
                self.func,
                "memcpy((char*)&__ret + {byte_off}, &box64_state.regs[{r}], {size});"
            )
            .unwrap();
        }
    }
}

// 这个是C 代码生成器的入口
pub fn gen_stub(args: CFunc, func_name: &str) -> Result<String> {
    let mut plan: CallPlan = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, args, &mut plan);
    if status != 0 {
        bail!("abi_plan_gen failed with status {status}");
    }
    let slice = if plan.args_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(plan.args, plan.args_len) }
    };
    let mut b = CCodegenBackend {
        func: String::new(),
        func_name: func_name.to_owned(),
    };
    lower_call(&plan, slice, &mut b);
    unsafe { free(plan.args.cast()) };
    Ok(b.func)
}

pub(crate) fn gen_stub_with_check(args: CFunc, func_name: *const c_char) -> Result<*mut c_char> {
    ensure!(!func_name.is_null(), "func_name is null");
    let name = unsafe { CStr::from_ptr(func_name) }.to_str()?;
    let code = gen_stub(args, name)?;
    let ptr = unsafe { malloc(code.len() + 1) } as *mut c_char;
    ensure!(!ptr.is_null(), "malloc failed");
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast(), code.len());
        *ptr.add(code.len()) = 0;
    }
    Ok(ptr)
}
