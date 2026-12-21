use abi_plan::{Register, X64Register};

pub(crate) fn x64_register(reg: Register) -> X64Register {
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

pub(crate) fn is_xmm(reg: X64Register) -> bool {
    reg as u32 >= X64Register::Xmm0 as u32
}
