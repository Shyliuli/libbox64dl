// LoongArch64 寄存器约定 (仅支持 Host 原生 ABI -> Guest x86-64 ABI):
//   s0 = emu* (x64emu_t*，跨 DynaCall 保存)
//   s1 = old_guest_sp (跨 DynaCall 保存，alloc_stack时保存)
//   s2 = sret_ptr (宿主传入的 sret 指针，或宿主栈上临时返回缓冲地址)
//   s3 = guest_sp (alloc_stack 后缓存，供 arg_to_stack 使用)
//   t0~t3= caller-saved 临时寄存器

use std::collections::HashMap;

use abi_plan::{Allocation, CFunc, Loc, Place, X64Register};
use anyhow::Result;

use super::{CallBackend, lower_call};

use crate::bindings::{DynaCall, offset_of_box64_state};
use crate::capi::LibHandle;
use crate::code_page::CodePages;
use crate::jit_abi::{HostReg, copy_bytes, emu_reg_offset, load_host_reg, store_host_reg};
use crate::jitasm::*;
use crate::plan::gen_plans;
use crate::{NativeFunc, X64Func};

struct EmitBackend<'a> {
    host_args: &'a [Place],
    host_ret: Place,
    func: X64Func, // guest 目标函数地址
    frame_size: usize,
    asm: LoongArch64Asm,
}

impl<'a> EmitBackend<'a> {
    fn new(host_args: &'a [Place], host_ret: Place, guest_ret: Place, func: X64Func) -> Self {
        // 临时栈上空间 解耦host与guest:
        // Host Direct: 临时栈上空间，ret_from_reg直接拷贝到这里,无论如何没有问题，解耦Guest Direct->Host Direct的不同ABI的分类复杂度
        // Host InDirect: 直接ret_from_reg拷贝的InDirect空间.
        let temp_sret = if matches!(host_ret.alloc, Allocation::Direct { .. }) {
            // 考虑到后续可能有稀奇古怪的各种ABI
            // 我们很多代码假设了至少16字节，干脆写个不小于16字节.
            guest_ret.size.max(16)
        } else {
            0
        };
        // 40B 保存 ra, s0..s3，8字节padding 加temp_sret,16字节对齐
        let frame_size = (48 + temp_sret + 15) & !15;
        Self {
            host_args,
            host_ret,
            func,
            frame_size,
            asm: LoongArch64Asm::new(),
        }
    }
    fn code(&self) -> &[u32] {
        &self.asm.code
    }
    // 我们的box64state使用initial-exec的TLS模型
    // 因此我们可以用$tp+固定offset访问
    fn emit_load_emu(&mut self, dst: u32) {
        // 我们假设它已经运行过init了.
        let off = unsafe { offset_of_box64_state } as i64;
        // 解引用把emu *放进去(而不是box64_state)
        self.asm.ld_d_off(dst, TP, off, T0);
    }

    fn emit_prologue(&mut self) {
        // 开辟栈帧
        self.asm.add_imm(SP, SP, -(self.frame_size as i64), T0);
        self.asm.st_d(RA, SP, 0);
        self.asm.st_d(S0, SP, 8);
        self.asm.st_d(S1, SP, 16);
        self.asm.st_d(S2, SP, 24);
        self.asm.st_d(S3, SP, 32);

        // s0: 设置emu
        self.emit_load_emu(S0);

        // s2: 设置sret
        match self.host_ret.alloc {
            Allocation::Direct { .. } => {
                // s2设置为sret(sp+48 的位置)
                self.asm.addi_d(S2, SP, 48);
            }
            Allocation::Indirect(l) => {
                match l {
                    // sret 从a0 传进来
                    Loc::Reg(_) => {
                        self.asm.addi_d(S2, A0, 0);
                    }
                    Loc::Stack(_) => {
                        unreachable!("sret Loc::Stack is impossible");
                    }
                }
            }
            Allocation::Void => {}
        }
    }
    fn emit_ret(&mut self) {
        // 返回值在栈上
        // HostPlan 从栈上取ret val
        if let Allocation::Direct { pieces, len } = self.host_ret.alloc {
            // Host Indirect时，我们把指针传给了s2，因此ret_from_reg已经做了复制
            // Host Direct时，s2是栈上的临时空间
            // 这样我们可以解耦Guest Reg -> Host Reg的问题
            for i in 0usize..len as usize {
                //memcpy(sp+48,pieces,pieces.size)
                if let Loc::Reg(r) = pieces[i].loc {
                    load_host_reg(
                        &mut self.asm,
                        HostReg::from_abi_plan_reg(r),
                        S2,
                        pieces[i].offset as i32,
                        pieces[i].size,
                        pieces[i].ext,
                    );
                } else {
                    unreachable!("host direct ret cannot be on stack: {:?}", pieces[i].loc);
                }
            }
        }
    }
    fn emit_epilogue(&mut self) {
        self.emit_ret();
        self.asm.ld_d(S3, SP, 32);
        self.asm.ld_d(S2, SP, 24);
        self.asm.ld_d(S1, SP, 16);
        self.asm.ld_d(S0, SP, 8);
        self.asm.ld_d(RA, SP, 0);
        self.asm.add_imm(SP, SP, self.frame_size as i64, T0);
        self.asm.jirl(ZERO, RA, 0);
    }

    fn emit_copy_arg(
        &mut self,
        idx: usize,
        arg_offset: usize,
        dst_base: u32,
        dst_offset: usize,
        size: usize,
    ) {
        if size == 0 {
            return;
        }

        let arg = self.host_args[idx];
        self.asm.add_imm(T0, dst_base, dst_offset as i64, T3);

        match arg.alloc {
            Allocation::Direct { pieces, len } => {
                let end = arg_offset + size;
                for piece in &pieces[..len as usize] {
                    let lo = arg_offset.max(piece.offset);
                    let hi = end.min(piece.offset + piece.size);
                    if lo >= hi {
                        continue;
                    }

                    let copy_size = hi - lo;
                    let src_offset = lo - piece.offset;
                    let target_offset = (lo - arg_offset) as i32;
                    match piece.loc {
                        Loc::Reg(r) => store_host_reg(
                            &mut self.asm,
                            HostReg::from_abi_plan_reg(r),
                            src_offset,
                            T0,
                            target_offset,
                            copy_size,
                        ),
                        Loc::Stack(stack_offset) => {
                            self.asm.add_imm(
                                T1,
                                SP,
                                (self.frame_size + stack_offset + src_offset) as i64,
                                T2,
                            );
                            copy_bytes(
                                &mut self.asm,
                                T1,
                                T0,
                                target_offset as usize,
                                copy_size,
                            );
                        }
                    }
                }
            }
            Allocation::Indirect(loc) => {
                match loc {
                    Loc::Reg(r) => match HostReg::from_abi_plan_reg(r) {
                        HostReg::Gpr(r) => self.asm.mov(T1, r),
                        HostReg::Fpr(_) => {
                            unreachable!("indirect argument pointer cannot be in an FPR")
                        }
                    },
                    Loc::Stack(stack_offset) => {
                        self.asm
                            .ld_d_off(T1, SP, (self.frame_size + stack_offset) as i64, T2);
                    }
                }
                if arg_offset != 0 {
                    self.asm.add_imm(T1, T1, arg_offset as i64, T2);
                }
                copy_bytes(&mut self.asm, T1, T0, 0, size);
            }
            Allocation::Void => unreachable!("void argument has nonzero copy size: {size}"),
        }
    }
}
impl CallBackend for EmitBackend<'_> {
    fn alloc_stack(&mut self, size: u64) {
        //  uint64_t __old_sp = box64_state.regs[RSP];
        //  uint64_t __sp = align_down(__old_sp - {size}, 16);
        //  box64_state.regs[RSP] = __sp;"
        // emu: s0
        // old_sp:s1
        // sp:s3
        let offset = emu_reg_offset(X64Register::Rsp);
        // old_sp = *(emu + offset)   (emu{gpr.....})
        self.asm.ld_d(S1, S0, offset as i32);
        // sp = old_sp - size
        self.asm.add_imm(S3, S1, -(size as i64), T0);
        // sp[0..3] = 0 (对齐)
        self.asm.bstrins_d(S3, ZERO, 3, 0);
        // *(emu + offset) = sp
        self.asm.st_d(S3, S0, offset as i32);
    }
    fn restore_stack(&mut self) {
        // *(emu + offset) = old_sp
        let offset = emu_reg_offset(X64Register::Rsp);
        self.asm.st_d(S1, S0, offset as i32);
    }

    fn setup_sret(&mut self) {
        // box64_state.regs[RDI] = (u64)&__ret;
        // __ret : s2
        let offset = emu_reg_offset(X64Register::Rdi);
        self.asm.st_d(S2, S0, offset as i32);
    }

    fn arg_to_stack(&mut self, idx: usize, offset: usize, size: usize) {
        self.emit_copy_arg(idx, 0, S3, offset, size);
    }

    fn arg_to_reg(&mut self, idx: usize, reg: X64Register, byte_off: usize, size: usize) {
        let reg_offset = emu_reg_offset(reg);
        self.emit_copy_arg(idx, byte_off, S0, reg_offset, size);
    }

    fn call(&mut self) {
        // DynaCall(emu,func,0)
        self.asm.mov(A0, S0);
        self.asm.load_u64(A1, self.func.as_addr() as u64);
        self.asm.mov(A2, ZERO);
        self.asm
            .load_u64(T0, DynaCall as *const () as usize as u64);
        self.asm.call_reg(T0);
    }

    fn ret_from_reg(&mut self, reg: X64Register, byte_off: usize, size: usize) {
        let reg_offset = emu_reg_offset(reg);
        // _ret=emu->reg()
        // 无条件复制给_ret(s2) 并在后面函数返回时映射到宿主寄存器
        self.asm.add_imm(T1, S0, reg_offset as i64, T3);
        self.asm.add_imm(T0, S2, byte_off as i64, T3);
        copy_bytes(&mut self.asm, T1, T0, 0, size);
    }
}
/// 基于C函数类型生成桩函数
/// Stubs: 桩函数管理器
/// func: x64函数指针
/// cfunc: C函数的args与ret类型
/// 返回值: 桩函数指针
fn emit_plan(stubs: &mut Stubs, func: X64Func, cfunc: CFunc) -> Result<NativeFunc> {
    let (host_plan, guest_plan) = gen_plans(cfunc)?;
    let host_args = host_plan.get_args();

    let mut backend = EmitBackend::new(host_args, host_plan.ret, guest_plan.ret, func);

    backend.emit_prologue();
    lower_call(&guest_plan, &mut backend);
    backend.emit_epilogue();

    // 这里不需要注册到hash表
    let stub_addr = stubs.pages.emit(backend.code())?;
    Ok(NativeFunc::from_addr(stub_addr))
}

#[derive(Default)]
pub(crate) struct Stubs {
    pub(crate) map: HashMap<X64Func, NativeFunc>,
    pages: CodePages,
}

/// func: 不支持变参！
/// 变参函数无法通过当前基于指针的HashTable获得唯一合法Stub.
/// 应该考虑，如果这一变参函数频繁被调用，则设置独立的接口(TODO)
/// 对于简单的日志等，使用runtime_nojit是个好的选择
pub(crate) fn box64dl_try_get_stub(handle: &LibHandle, func: X64Func, cfunc: CFunc) -> NativeFunc {
    let mut cache = handle.stubs.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(stub) = cache.map.get(&func) {
        return *stub;
    }
    match emit_plan(&mut cache, func, cfunc) {
        Ok(stub) => {
            cache.map.insert(func, stub);
            stub
        }
        Err(e) => {
            // TODO: eprintln! 换为thread_local_err+thread_local C字符串
            eprintln!(
                "box64dl: failed to emit stub for guest func {:#x}: {e:#}",
                func.as_addr()
            );
            NativeFunc::from_ptr(std::ptr::null_mut())
        }
    }
}
