use abi_plan::{ABI, CFunc, CallPlan, X64Register, abi_plan_gen};
use anyhow::{Result, bail};
use std::fmt::Write;

use super::{CallBackend, is_xmm, lower_call};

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
    fn arg_to_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize) {
        if is_xmm(reg) {
            let i = reg as u32 - X64Register::Xmm0 as u32;
            writeln!(
                self.func,
                "memcpy(&box64_state.xmm[{i}].lo, (const char*)&__arg{idx} + {byte_off}, {size});"
            )
            .expect("writeln error!");
        } else {
            let r = reg as u32;
            writeln!(
                self.func,
                "memcpy(&box64_state.regs[{r}], (const char*)&__arg{idx} + {byte_off}, {size});"
            )
            .expect("writeln error!");
        }
    }
    fn call(&mut self) {
        writeln!(
            self.func,
            "box64dl_dynacall(box64_state.emu, (usize)__{}_sym, 0);",
            self.func_name
        )
        .expect("writeln error!");
    }
    fn ret_from_reg(&mut self, reg: X64Register, byte_off: usize, size: usize) {
        if is_xmm(reg) {
            let i = reg as u32 - X64Register::Xmm0 as u32;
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

/// # Safety
/// 调用期间，`args` 的参数数组和所有嵌套类型指针必须按声明长度有效且可读。
pub unsafe fn gen_stub(args: CFunc, func_name: &str) -> Result<String> {
    let mut plan: CallPlan = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, args, &mut plan);
    if status != 0 {
        bail!("abi_plan_gen failed with status {status}");
    }

    let mut b = CCodegenBackend {
        func: String::new(),
        func_name: func_name.to_owned(),
    };
    lower_call(&plan, &mut b);
    Ok(b.func)
}
