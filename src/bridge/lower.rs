use abi_plan::{Allocation, CallPlan, Loc, X64Register};

use crate::register::x64_register;
// 可被复用的是取参数的部分，不是call的部分
// 因此我们不需要类似Call lowering的调用环境搭建
// 只需要抽出“从x64取参数”的部分
pub(crate) trait WrapperBackend {
    fn arg_from_stack(&mut self, idx: usize, offset: usize, size: usize);
    fn arg_from_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize);
    fn call(&mut self);
    fn ret_to_reg(&mut self, reg: X64Register, byte_off: usize, size: usize);
    fn ret_to_indirect(&mut self, loc: Loc, size: usize);
}

/// x64 call host, plan为X64Sys CallPlan
pub(crate) fn lower_wrapper<B: WrapperBackend>(plan: &CallPlan, backend: &mut B) {
    for (i, arg) in plan.get_args().iter().enumerate() {
        match arg.alloc {
            Allocation::Void => {}
            Allocation::Direct { pieces, len } => {
                for piece in &pieces[..len as usize] {
                    match piece.loc {
                        Loc::Stack(offset) => {
                            backend.arg_from_stack(i, offset, piece.size);
                        }
                        Loc::Reg(reg) => {
                            backend.arg_from_reg(i, x64_register(reg), piece.offset, piece.size);
                        }
                    }
                }
            }
            Allocation::Indirect(_) => unreachable!("x86-64 SysV has no indirect args"),
        }
    }

    backend.call();

    match plan.ret.alloc {
        Allocation::Void => {}
        Allocation::Direct { pieces, len } => {
            for piece in &pieces[..len as usize] {
                let Loc::Reg(reg) = piece.loc else {
                    unreachable!("return layout cannot be stack");
                };
                backend.ret_to_reg(x64_register(reg), piece.offset, piece.size);
            }
        }
        Allocation::Indirect(loc) => {
            backend.ret_to_indirect(loc, plan.ret.size);
        }
    }
}
