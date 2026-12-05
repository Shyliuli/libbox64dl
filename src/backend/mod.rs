pub mod ccodegen;
pub mod emit;
pub mod exec;

use abi_plan::{Allocation, CallPlan, Loc, Place, Register, X64Register};

fn align_down(x: u64, align: u64) -> u64 {
    x & !(align - 1)
}

fn is_xmm(r: Register) -> bool {
    r >= (X64Register::Xmm0 as u32)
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
    fn arg_to_reg(&mut self, idx: usize, reg: Register, byte_off: usize, size: usize);
    fn call(&mut self);
    fn ret_from_reg(&mut self, reg: Register, byte_off: usize, size: usize);
}

// 抽象出来的call解释器
fn lower_call<B: CallBackend>(plan: &CallPlan, args: &[Place], b: &mut B) {
    b.alloc_stack(plan.stack_size as u64);
    if matches!(plan.ret.alloc, Allocation::Indirect(_)) {
        b.setup_sret();
    }
    for (i, p) in args.iter().enumerate() {
        match p.alloc {
            Allocation::Void => {}
            Allocation::Direct { pieces, len } => {
                for piece in &pieces[..len as usize] {
                    match piece.loc {
                        Loc::Stack(offset) => b.arg_to_stack(i, offset, piece.size),
                        Loc::Reg(reg) => b.arg_to_reg(i, reg, piece.offset, piece.size),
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
                    Loc::Reg(reg) => b.ret_from_reg(reg, piece.offset, piece.size),
                    Loc::Stack(_) => unreachable!("return layout cannot be stack"),
                }
            }
        }
    }
}

