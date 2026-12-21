use abi_plan::{ABI, Allocation, CFunc, CType, CallPlan, Loc, X64Register, abi_plan_gen};
use anyhow::{Result, bail};
use std::fmt::Write;

use super::lower::{WrapperBackend, lower_wrapper};
use crate::register::is_xmm;
// 我们假设了arg和ret等变量名，因此不需要维护他们的状态
// 由host编译器来保证变量长度，类型一致，只需要类似memcpy(&host_val,reg[R],CallPlan.arg.len())
struct CCodegenWrapperBackend {
    // 函数体
    func: String,
    returns_value: bool,
    arg_count: usize,
}

impl CCodegenWrapperBackend {
    fn write_bytes(&mut self, dst: &str, src: &str, size: usize) {
        writeln!(
            self.func,
            "    memcpy((void*)({dst}), (const void*)({src}), {size});"
        )
        .expect("writeln error!");
    }
}

impl WrapperBackend for CCodegenWrapperBackend {
    fn arg_from_stack(&mut self, idx: usize, offset: usize, size: usize) {
        //[RSP]+offset
        let src = format!(
            "(usize)emu->regs[{}].q[0] + 8 + {offset}",
            X64Register::Rsp as u32
        );
        self.write_bytes(&format!("&__arg{idx}"), &src, size);
    }

    fn arg_from_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize) {
        let dst = if byte_off == 0 {
            format!("&__arg{idx}")
        } else {
            // 带有offset的情况，我们通过指针计算得到dst
            format!("(char*)&__arg{idx} + {byte_off}")
        };
        let src = if is_xmm(reg) {
            let i = reg as u32 - X64Register::Xmm0 as u32;
            format!("&emu->xmm[{i}]")
        } else {
            let r = reg as u32;
            format!("&emu->regs[{r}]")
        };
        self.write_bytes(&dst, &src, size);
    }

    fn call(&mut self) {
        //args = "__arg0,__arg1..."
        let args = (0..self.arg_count)
            .map(|i| format!("__arg{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        if self.returns_value {
            writeln!(self.func, "    __ret = fn({args});").expect("writeln error!");
        } else {
            writeln!(self.func, "    fn({args});").expect("writeln error!");
        }
    }

    fn ret_to_reg(&mut self, reg: X64Register, byte_off: usize, size: usize) {
        let src = if byte_off == 0 {
            "&__ret".to_owned()
        } else {
            format!("(char*)&__ret + {byte_off}")
        };
        let dst = if is_xmm(reg) {
            let i = reg as u32 - X64Register::Xmm0 as u32;
            format!("&emu->xmm[{i}]")
        } else {
            let r = reg as u32;
            format!("&emu->regs[{r}]")
        };
        self.write_bytes(&dst, &src, size);
    }

    // 2. If the type has class MEMORY, then the caller provides space for the return value
    //and passes the address of this storage in %rdi as if it were the first argument to the
    //function. In effect, this address becomes a hidden first argument. This storage
    //must not overlap any data visible to the callee through other names than this argument.
    //On return %rax will contain the address that has been passed in by the caller in %rdi
    fn ret_to_indirect(&mut self, loc: Loc, size: usize) {
        assert!(matches!(loc, Loc::Reg(reg) if reg == X64Register::Rdi as u32));
        self.write_bytes("__sret", "&__ret", size);
        // 隐式返回需要将地址写入RAX
        writeln!(
            self.func,
            "    emu->regs[{}].q[0] = __sret;",
            X64Register::Rax as u32
        )
        .expect("writeln error!");
    }
}

// 生成函数体，不负责生成 wrapper 函数声明和 C 类型声明。
//
// 外部生成的 wrapper 假设为：
//
// void __wrapper_func_name(x64emu_t* emu, usize fnc) {
//     RealFnType fn = (RealFnType)fnc;
//     RealArgType0 __arg0;
//     RealArgType1 __arg1;
//     ...
//     RealRetType __ret; // 仅非 void 返回值需要
//     <这里插入 gen_wrapper 返回的函数体>
// }
//
// RealFnType、RealArgTypeN 和 RealRetType 必须来自目标函数的真实 C 声明，
// 并且 fn 的参数顺序与 CFunc::args 一致。宿主编译器需要看到真实类型才能
// 生成正确的宿主 ABI 调用，本生成器只负责在 x64 状态和这些局部变量之间拷贝字节。
/// # Safety
/// 调用期间，`cfunc` 的参数数组和所有嵌套类型指针必须按声明长度有效且可读。
pub unsafe fn gen_wrapper(cfunc: CFunc) -> Result<String> {
    let mut plan: CallPlan = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, cfunc, &mut plan);
    if status != 0 {
        bail!("abi_plan_gen failed with status {status}");
    }

    let mut backend = CCodegenWrapperBackend {
        func: String::new(),
        returns_value: !matches!(cfunc.ret, CType::Void),
        arg_count: cfunc.args_len as usize,
    };
    if matches!(plan.ret.alloc, Allocation::Indirect(_)) {
        writeln!(
            backend.func,
            "    usize __sret = emu->regs[{}].q[0];",
            X64Register::Rdi as u32
        )
        .expect("writeln error!");
    }
    lower_wrapper(&plan, &mut backend);
    Ok(backend.func)
}
