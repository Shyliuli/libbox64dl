use abi_plan::{Ext, Loong64Register, X64Register};

use crate::capi::{emu_regs_offset, emu_xmm_offset};
use crate::jitasm::*;
use crate::register::is_xmm;

#[derive(Clone, Copy)]
pub(crate) enum HostReg {
    Gpr(u32),
    Fpr(u32),
}

impl HostReg {
    pub(crate) fn from_abi_plan_reg(reg: u32) -> Self {
        let gprs = Loong64Register::A0 as u32..=Loong64Register::A7 as u32;
        let fprs = Loong64Register::Fa0 as u32..=Loong64Register::Fa7 as u32;
        if gprs.contains(&reg) {
            Self::Gpr(A0 + (reg - Loong64Register::A0 as u32))
        } else if fprs.contains(&reg) {
            Self::Fpr(FA0 + (reg - Loong64Register::Fa0 as u32))
        } else {
            unreachable!("invalid LoongArch64 register: {reg}");
        }
    }
}

pub(crate) fn emu_reg_offset(reg: X64Register) -> usize {
    if is_xmm(reg) {
        (unsafe { emu_xmm_offset() }) + (reg as u32 - X64Register::Xmm0 as u32) as usize * 16
    } else {
        (unsafe { emu_regs_offset() }) + reg as usize * 8
    }
}

pub(crate) fn load_host_reg(
    asm: &mut LoongArch64Asm,
    reg: HostReg,
    base: u32,
    offset: i32,
    size: usize,
    ext: Ext,
) {
    match reg {
        HostReg::Gpr(reg) => match (size, ext) {
            (1, Ext::Sext) => asm.ld_b(reg, base, offset),
            (1, Ext::Zext | Ext::None) => asm.ld_bu(reg, base, offset),
            (2, Ext::Sext) => asm.ld_h(reg, base, offset),
            (2, Ext::Zext | Ext::None) => asm.ld_hu(reg, base, offset),
            (4, Ext::Sext) => asm.ld_w(reg, base, offset),
            (4, Ext::Zext | Ext::None) => asm.ld_wu(reg, base, offset),
            (3 | 5 | 6 | 7 | 8, Ext::None) => asm.ld_d(reg, base, offset),
            (size, ext) => {
                unreachable!("invalid host GPR piece: size={size}, ext={ext:?}");
            }
        },
        HostReg::Fpr(reg) => {
            assert!(
                matches!(ext, Ext::None),
                "host FPR piece cannot request extension: {ext:?}"
            );
            match size {
                4 => asm.fld_s(reg, base, offset),
                8 => asm.fld_d(reg, base, offset),
                size => unreachable!("invalid host FPR piece size: {size}"),
            }
        }
    }
}

pub(crate) fn store_host_reg(
    asm: &mut LoongArch64Asm,
    reg: HostReg,
    src_offset: usize,
    dst: u32,
    dst_offset: i32,
    size: usize,
) {
    if size == 0 {
        return;
    }

    match reg {
        HostReg::Gpr(reg) => {
            let src = if src_offset == 0 {
                reg
            } else {
                assert!(src_offset * 8 < 64);
                asm.mov(T2, reg);
                asm.srli_d(T2, T2, (src_offset * 8) as u32);
                T2
            };
            store_gpr_bytes(asm, src, dst, dst_offset, size);
        }
        HostReg::Fpr(reg) => {
            assert_eq!(src_offset, 0, "partial FPR piece cannot be copied");
            match size {
                4 => asm.fst_s(reg, dst, dst_offset),
                8 => asm.fst_d(reg, dst, dst_offset),
                size => unreachable!("invalid host FPR piece size: {size}"),
            }
        }
    }
}

/// 从 Host 寄存器写回内存。部分 GPR 拷贝会使用 T2。
fn store_gpr_bytes(
    asm: &mut LoongArch64Asm,
    src: u32,
    dst: u32,
    dst_offset: i32,
    size: usize,
) {
    match size {
        1 => asm.st_b(src, dst, dst_offset),
        2 => asm.st_h(src, dst, dst_offset),
        4 => asm.st_w(src, dst, dst_offset),
        8 => asm.st_d(src, dst, dst_offset),
        size if size < 8 => {
            asm.mov(T2, src);
            for i in 0..size {
                asm.st_b(T2, dst, dst_offset + i as i32);
                if i + 1 < size {
                    asm.srli_d(T2, T2, 8);
                }
            }
        }
        size => unreachable!("invalid GPR copy size: {size}"),
    }
}

/// 精确复制 `size` 字节。
/// `size > 32` 时要求 `dst_offset == 0`，并推进 `src`、`dst`；临时使用 T2、T3。
pub(crate) fn copy_bytes(
    asm: &mut LoongArch64Asm,
    src: u32,
    dst: u32,
    dst_offset: usize,
    size: usize,
) {
    if size == 0 {
        return;
    }
    if size <= 32 {
        for i in 0..size {
            asm.ld_bu(T2, src, i as i32);
            asm.st_b(T2, dst, (dst_offset + i) as i32);
        }
        return;
    }

    assert_eq!(dst_offset, 0, "large copy must start at dst");
    asm.load_u64(T3, size as u64);
    let loop_start = asm.code.len();
    asm.ld_bu(T2, src, 0);
    asm.st_b(T2, dst, 0);
    asm.addi_d(src, src, 1);
    asm.addi_d(dst, dst, 1);
    asm.addi_d(T3, T3, -1);
    let loop_offset = -((asm.code.len() - loop_start) as i32) * 4;
    asm.bne(T3, ZERO, loop_offset);
}
