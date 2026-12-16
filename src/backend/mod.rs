pub mod ccodegen;
pub mod emit;
pub mod exec;

use abi_plan::{Allocation, CallPlan, Loc, Place, Register, X64Register};

fn align_down(x: u64, align: u64) -> u64 {
    x & !(align - 1)
}

fn x64_register(reg: Register) -> X64Register {
    const REGISTERS: [X64Register; 18] = [
        X64Register::Rax,
        X64Register::Rcx,
        X64Register::Rdx,
        X64Register::Rbx,
        X64Register::Rsp,
        X64Register::Rbp,
        X64Register::Rsi,
        X64Register::Rdi,
        X64Register::R8,
        X64Register::R9,
        X64Register::Xmm0,
        X64Register::Xmm1,
        X64Register::Xmm2,
        X64Register::Xmm3,
        X64Register::Xmm4,
        X64Register::Xmm5,
        X64Register::Xmm6,
        X64Register::Xmm7,
    ];

    match REGISTERS.get(reg as usize) {
        Some(reg) => *reg,
        None => unreachable!("invalid x86-64 register: {reg}"),
    }
}

fn is_xmm(reg: X64Register) -> bool {
    reg as u32 >= X64Register::Xmm0 as u32
}



// 我们将Call抽象为一个解释器
// 它读取CallPlan，并解析执行一些操作
// 一个直接的想法是，如果它通过这些标准接口操作
// 并允许我么将标准接口替换为生成等价C代码或者生成机器码
// 那么我们将自动获得一个代码生成器和编译器(后者可以用于jit)
// 对于编译器的目的，我们也可以将函数标记为always_inline
// 并将CallPlan在编译期生成为常量
// 在足够的优化等级下，它会一路常量展开，去循环.....
// 变成一个“被编译出来的最优的call”，效果和生成C代码再编译几乎等价
// 但这听起来并不是很好维护...
trait CallBackend {
    fn alloc_stack(&mut self, size: u64);
    fn restore_stack(&mut self);
    fn setup_sret(&mut self);
    fn arg_to_stack(&mut self, idx: usize, offset: usize, size: usize);
    fn arg_to_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize);
    fn call(&mut self);
    fn ret_from_reg(&mut self, reg: X64Register, byte_off: usize, size: usize);
}

// 抽象出来的call解释器
fn lower_call<B: CallBackend>(plan: &CallPlan, b: &mut B) {
    b.alloc_stack(plan.stack_size as u64);
    if matches!(plan.ret.alloc, Allocation::Indirect(_)) {
        b.setup_sret();
    }
    let args = plan.get_args();
    for (i, p) in args.iter().enumerate() {
        match p.alloc {
            Allocation::Void => {}
            Allocation::Direct { pieces, len } => {
                for piece in &pieces[..len as usize] {
                    match piece.loc {
                        Loc::Stack(offset) => b.arg_to_stack(i, offset, piece.size),
                        Loc::Reg(reg) => {
                            b.arg_to_reg(i, x64_register(reg), piece.offset, piece.size)
                        }
                    }
                }
            }
           Allocation::Indirect(_) => unreachable!("x86-64 SysV has no indirect args"),
        }
    }
    b.call();
    b.restore_stack();
    match plan.ret.alloc {
        Allocation::Void | Allocation::Indirect(_) => {}
        Allocation::Direct { pieces, len } => {
            for piece in &pieces[..len as usize] {
                match piece.loc {
                    Loc::Reg(reg) => b.ret_from_reg(x64_register(reg), piece.offset, piece.size),
                    Loc::Stack(_) => unreachable!("return layout cannot be stack"),
                }
            }
        }
    }
}

