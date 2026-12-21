use abi_plan::{Allocation, CFunc, Loc, Loong64Register, Place, X64Register};
use anyhow::Result;

use super::lower::{WrapperBackend, lower_wrapper};
use crate::align::align_up;
use crate::jit_abi::{HostReg, copy_bytes, emu_reg_offset, load_host_reg, store_host_reg};
use crate::jitasm::*;
use crate::plan::gen_plans;

struct JitWrapperBackend<'a> {
    asm: LoongArch64Asm,
    host_args: &'a [Place],
    host_ret: Place,
    frame_size: i64,
}

impl JitWrapperBackend<'_> {
    fn emit_prologue(&mut self, guest_ret: Place) {
        self.asm.add_imm(SP, SP, -self.frame_size, T0);
        let saved = self.frame_size - 32;
        self.asm.st_d_off(RA, SP, saved, T0);
        self.asm.st_d_off(S0, SP, saved + 8, T0);
        self.asm.st_d_off(S1, SP, saved + 16, T0);
        self.asm.st_d_off(S2, SP, saved + 24, T0);

        self.asm.mov(S0, A0);
        self.asm.mov(S1, A1);
        match guest_ret.alloc {
            Allocation::Void => {}
            Allocation::Direct { .. } => {
                assert!(guest_ret.size <= 16);
                self.asm.add_imm(S2, SP, saved - 16, T0);
            }
            Allocation::Indirect(Loc::Reg(reg)) => {
                assert_eq!(reg, X64Register::Rdi as u32);
                let offset = emu_reg_offset(X64Register::Rdi);
                self.asm.ld_d_off(S2, S0, offset as i64, T0);
            }
            Allocation::Indirect(Loc::Stack(_)) => unreachable!("guest sret must be in RDI"),
        }
    }

    fn emit_epilogue(&mut self) {
        let saved = self.frame_size - 32;
        self.asm.ld_d_off(RA, SP, saved, T0);
        self.asm.ld_d_off(S0, SP, saved + 8, T0);
        self.asm.ld_d_off(S1, SP, saved + 16, T0);
        self.asm.ld_d_off(S2, SP, saved + 24, T0);
        self.asm.add_imm(SP, SP, self.frame_size, T0);
        self.asm.jirl(ZERO, RA, 0);
    }

    fn emit_copy_arg(&mut self, idx: usize, arg_offset: usize, src: u32, size: usize) {
        let Allocation::Direct { pieces, len } = self.host_args[idx].alloc else {
            unreachable!("expected a direct host argument");
        };
        for piece in &pieces[..len as usize] {
            let lo = arg_offset.max(piece.offset);
            let hi = (arg_offset + size).min(piece.offset + piece.size);
            if lo >= hi {
                continue;
            }
            let src_offset = (lo - arg_offset) as i32;
            let copy_size = hi - lo;
            match piece.loc {
                Loc::Reg(reg) => {
                    assert_eq!(copy_size, piece.size, "partial host register load");
                    load_host_reg(
                        &mut self.asm,
                        HostReg::from_abi_plan_reg(reg),
                        src,
                        src_offset,
                        piece.size,
                        piece.ext,
                    );
                }
                Loc::Stack(offset) => {
                    self.asm.addi_d(T1, src, src_offset);
                    self.asm.add_imm(T4, SP, offset as i64, T2);
                    copy_bytes(&mut self.asm, T1, T4, lo - piece.offset, copy_size);
                }
            }
        }
    }

    fn emit_capture_host_ret(&mut self) {
        let Allocation::Direct { pieces, len } = self.host_ret.alloc else {
            return;
        };
        for piece in &pieces[..len as usize] {
            let Loc::Reg(reg) = piece.loc else {
                unreachable!("host direct return cannot be on the stack");
            };
            store_host_reg(
                &mut self.asm,
                HostReg::from_abi_plan_reg(reg),
                0,
                S2,
                piece.offset as i32,
                piece.size,
            );
        }
    }
}

impl WrapperBackend for JitWrapperBackend<'_> {
    fn arg_from_stack(&mut self, idx: usize, offset: usize, size: usize) {
        let rsp_offset = emu_reg_offset(X64Register::Rsp);
        self.asm.ld_d_off(T0, S0, rsp_offset as i64, T2);
        self.asm.add_imm(T0, T0, (8 + offset) as i64, T2);
        let Allocation::Indirect(loc) = self.host_args[idx].alloc else {
            return self.emit_copy_arg(idx, 0, T0, size);
        };
        assert_eq!(size, self.host_args[idx].size);
        match loc {
            Loc::Reg(reg) => match HostReg::from_abi_plan_reg(reg) {
                HostReg::Gpr(reg) => self.asm.mov(reg, T0),
                HostReg::Fpr(_) => unreachable!("indirect argument pointer cannot be in an FPR"),
            },
            Loc::Stack(offset) => self.asm.st_d_off(T0, SP, offset as i64, T2),
        }
    }

    fn arg_from_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize) {
        let reg_offset = emu_reg_offset(reg);
        self.asm.add_imm(T0, S0, reg_offset as i64, T2);
        self.emit_copy_arg(idx, byte_off, T0, size);
    }

    fn call(&mut self) {
        if let Allocation::Indirect(loc) = self.host_ret.alloc {
            assert!(matches!(loc, Loc::Reg(reg) if reg == Loong64Register::A0 as u32));
            self.asm.mov(A0, S2);
        }
        self.asm.call_reg(S1);
        self.emit_capture_host_ret();
    }

    fn ret_to_reg(&mut self, reg: X64Register, byte_off: usize, size: usize) {
        self.asm.addi_d(T0, S2, byte_off as i32);
        let reg_offset = emu_reg_offset(reg);
        self.asm.add_imm(T1, S0, reg_offset as i64, T2);
        copy_bytes(&mut self.asm, T0, T1, 0, size);
    }

    fn ret_to_indirect(&mut self, _loc: Loc, _size: usize) {
        let offset = emu_reg_offset(X64Register::Rax);
        self.asm.st_d_off(S2, S0, offset as i64, T0);
    }
}

pub(crate) fn gen_wrapper_code(cfunc: CFunc) -> Result<Vec<u32>> {
    let (host_plan, guest_plan) = gen_plans(cfunc)?;
    let temp_ret = if matches!(guest_plan.ret.alloc, Allocation::Direct { .. }) {
        16
    } else {
        0
    };
    let mut backend = JitWrapperBackend {
        asm: LoongArch64Asm::new(),
        host_args: host_plan.get_args(),
        host_ret: host_plan.ret,
        frame_size: align_up(host_plan.stack_size, 16) as i64 + temp_ret + 32,
    };

    backend.emit_prologue(guest_plan.ret);
    lower_wrapper(&guest_plan, &mut backend);
    backend.emit_epilogue();
    Ok(backend.asm.code)
}
