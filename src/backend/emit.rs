// LoongArch64 寄存器约定 (仅支持 Host 原生 ABI -> Guest x86-64 ABI):
//   s0 = emu* (x64emu_t*，跨 DynaCall 保存)
//   s1 = old_guest_sp (跨 DynaCall 保存，alloc_stack时保存)
//   s2 = sret_ptr (宿主传入的 sret 指针，或宿主栈上临时返回缓冲地址)
//   s3 = guest_sp (alloc_stack 后缓存，供 arg_to_stack 使用)
//   t0~t3= caller-saved 临时寄存器

use std::collections::HashMap;

use abi_plan::*;
use anyhow::{Context, Result, bail, ensure};
use cinline::c;

use super::{CallBackend, is_xmm, lower_call};

use crate::bindings::{DynaCall, offset_of_box64_state};
use crate::capi::{LibHandle, emu_regs_offset, emu_xmm_offset};
use crate::jitasm::*;
use crate::{NativeFunc, X64Func};

enum HostReg {
    Gpr(u32),
    Fpr(u32),
}

/// 模拟 x86-64 寄存器在 `x64emu_t` 中的字节偏移。
fn emu_reg_offset(reg: X64Register) -> usize {
    if is_xmm(reg) {
        (unsafe { emu_xmm_offset() }) + (reg as u32 - X64Register::Xmm0 as u32) as usize * 16
    } else {
        (unsafe { emu_regs_offset() }) + reg as usize * 8
    }
}

impl HostReg {
    fn from_abi_plan_reg(r: u32) -> HostReg {
        let a0 = Loong64Register::A0 as u32;
        let a7 = Loong64Register::A7 as u32;
        let fa0 = Loong64Register::Fa0 as u32;
        let fa7 = Loong64Register::Fa7 as u32;
        if (a0..=a7).contains(&r) {
            HostReg::Gpr(A0 + (r - a0))
        } else if (fa0..=fa7).contains(&r) {
            HostReg::Fpr(FA0 + (r - fa0))
        } else {
            unreachable!("invalid Loong64Register: {r}");
        }
    }
}

struct EmitBackend<'a> {
    host_args: &'a [Place],
    host_ret: Place,
    guest_ret: Place,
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
            guest_ret,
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
                    // 这是abi_plan的寄存器枚举
                    let r = HostReg::from_abi_plan_reg(r);
                    match r {
                        //整数
                        HostReg::Gpr(r) => {
                            let off = pieces[i].offset as i32;
                            match (pieces[i].size, pieces[i].ext) {
                                (1, Ext::Sext) => self.asm.ld_b(r, S2, off),
                                (1, Ext::Zext | Ext::None) => self.asm.ld_bu(r, S2, off),
                                (2, Ext::Sext) => self.asm.ld_h(r, S2, off),
                                (2, Ext::Zext | Ext::None) => self.asm.ld_hu(r, S2, off),
                                (4, Ext::Sext) => self.asm.ld_w(r, S2, off),
                                (4, Ext::Zext | Ext::None) => self.asm.ld_wu(r, S2, off),
                                // 其他的，比如char[3]，以及正常的int64，都是直接作为值复制
                                // 对于 char[3] 等，直接拷进寄存器高位无害.
                                (3 | 5 | 6 | 7 | 8, Ext::None) => self.asm.ld_d(r, S2, off),
                                (size, ext) => {
                                    unreachable!("invalid gpr ret piece: size={size}, ext={ext:?}");
                                }
                            }
                        }
                        // 浮点
                        HostReg::Fpr(r) => {
                            let off = pieces[i].offset as i32;
                            match pieces[i].size {
                                4 => self.asm.fld_s(r, S2, off),
                                8 => self.asm.fld_d(r, S2, off),
                                size => unreachable!("invalid fpr ret piece: size={size}"),
                            }
                        }
                    }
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

    fn emit_copy_bytes(&mut self, src: u32, dst: u32, dst_offset: usize, size: usize) {
        if size <= 32 {
            for i in 0..size {
                self.asm.ld_bu(T2, src, i as i32);
                self.asm.st_b(T2, dst, (dst_offset + i) as i32);
            }
            return;
        }

        assert_eq!(dst_offset, 0, "large copy must start at dst");
        self.asm.load_u64(T2, size as u64);
        let loop_start = self.asm.code.len();
        self.asm.ld_bu(T3, src, 0);
        self.asm.st_b(T3, dst, 0);
        self.asm.addi_d(src, src, 1);
        self.asm.addi_d(dst, dst, 1);
        self.asm.addi_d(T2, T2, -1);
        // loongarch 指令长度4字节
        let loop_offset = -((self.asm.code.len() - loop_start) as i32) * 4;
        // jmp
        self.asm.bne(T2, ZERO, loop_offset);
    }

    fn emit_store_gpr_bytes(&mut self, src: u32, dst: u32, dst_offset: i32, size: usize) {
        match size {
            0 => {}
            1 => self.asm.st_b(src, dst, dst_offset),
            2 => self.asm.st_h(src, dst, dst_offset),
            4 => self.asm.st_w(src, dst, dst_offset),
            8 => self.asm.st_d(src, dst, dst_offset),
            size if size < 8 => {
                self.asm.mov(T2, src);
                for i in 0..size {
                    self.asm.st_b(T2, dst, dst_offset + i as i32);
                    if i + 1 < size {
                        self.asm.srli_d(T2, T2, 8);
                    }
                }
            }
            size => unreachable!("invalid GPR copy size: {size}"),
        }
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
                        Loc::Reg(r) => match HostReg::from_abi_plan_reg(r) {
                            HostReg::Gpr(r) => {
                                let src = if src_offset == 0 {
                                    r
                                } else {
                                    assert!(src_offset * 8 < 64);
                                    self.asm.srli_d(T2, r, (src_offset * 8) as u32);
                                    T2
                                };
                                self.emit_store_gpr_bytes(src, T0, target_offset, copy_size);
                            }
                            HostReg::Fpr(r) => {
                                assert_eq!(src_offset, 0, "partial FPR piece cannot be copied");
                                match copy_size {
                                    4 => self.asm.fst_s(r, T0, target_offset),
                                    8 => self.asm.fst_d(r, T0, target_offset),
                                    size => unreachable!("invalid FPR piece size: {size}"),
                                }
                            }
                        },
                        Loc::Stack(stack_offset) => {
                            self.asm.add_imm(
                                T1,
                                SP,
                                (self.frame_size + stack_offset + src_offset) as i64,
                                T2,
                            );
                            self.emit_copy_bytes(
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
                self.emit_copy_bytes(T1, T0, 0, size);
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
        self.emit_copy_bytes(T1, T0, 0, size);
    }
}
/// 基于C函数类型生成桩函数
/// Stubs: 桩函数管理器
/// func: x64函数指针
/// cfunc: C函数的args与ret类型
/// 返回值: 桩函数指针
fn emit_plan(stubs: &mut Stubs, func: X64Func, cfunc: CFunc) -> Result<NativeFunc> {
    let mut host_plan = unsafe { core::mem::zeroed() };
    let status = abi_plan_gen(ABI::LoongArch64Lp64d, cfunc, &mut host_plan);
    if status != 0 {
        bail!("abi_plan_gen failed,status: {}", status);
    }
    let host_args = host_plan.get_args();

    let mut guest_plan = unsafe { core::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, cfunc, &mut guest_plan);
    if status != 0 {
        bail!("abi_plan_gen failed,status: {}", status);
    }

    let mut backend = EmitBackend::new(host_args, host_plan.ret, guest_plan.ret, func);

    backend.emit_prologue();
    lower_call(&guest_plan, &mut backend);
    backend.emit_epilogue();

    // 这里不需要注册到hash表
    let stub_addr = stubs.emit_to_stub(backend.code())?;
    Ok(NativeFunc::from_addr(stub_addr))
}

#[derive(Default)]
pub(crate) struct Stubs {
    pub(crate) map: HashMap<X64Func, NativeFunc>,
    code_page: Vec<CodePage>,
}
// 一个CodePage的字节数
const STUB_CACHE_PAGE_SIZE: usize = 1024 * 64;
impl Stubs {
    fn emit_to_stub(&mut self, stub: &[u32]) -> Result<usize> {
        // stub.len() 是指令条数，容量按字节比较，一条 LoongArch64 指令 4 字节
        let bytes = stub.len().checked_mul(4).context("stub size overflow")?;
        ensure!(
            bytes <= STUB_CACHE_PAGE_SIZE,
            "stub is too large: {bytes} bytes (limit: {STUB_CACHE_PAGE_SIZE})"
        );
        if let Some(page) = self.code_page.last_mut()
            && page.remaining() >= bytes
        {
            return page.write(stub);
        }
        // 当前页放不下(或还没有页)，新开一页；mmap 失败时把错误上抛，避免向空指针写代码
        let mut page = CodePage::new(STUB_CACHE_PAGE_SIZE)?;
        let pointer = page.write(stub)?;
        self.code_page.push(page);
        Ok(pointer)
    }
}

// bump内存分配器，管理RWX内存页
struct CodePage {
    ptr: *mut u8,
    cap: usize,
    used: usize,
}
// 仅在 StubCache 的 Mutex 内访问
unsafe impl Send for CodePage {}
impl Drop for CodePage {
    fn drop(&mut self) {
        if self.ptr.is_null() || self.cap == 0 {
            return;
        }
        let ptr = self.ptr;
        let cap = self.cap;
        unsafe {
            c! {(ptr: *mut u8, cap: usize)
                munmap(ptr, cap);
            };
        }
    }
}
impl CodePage {
    fn new(cap: usize) -> Result<Self> {
        // mmap第一个page
        let ptr: *mut u8 = unsafe {
            c! {(cap: usize) -> *mut u8
                void *p = mmap(NULL, cap, PROT_READ | PROT_WRITE | PROT_EXEC,
                               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
                return p == MAP_FAILED ? NULL : p;
            }
        };
        ensure!(
            !ptr.is_null(),
            "failed to mmap {cap} bytes for stub code page"
        );
        Ok(Self { ptr, cap, used: 0 })
    }
    // 剩余可用字节数
    fn remaining(&self) -> usize {
        self.cap - self.used
    }
    fn write(&mut self, data: &[u32]) -> Result<usize> {
        let data_size = data.len() * 4;
        if self.remaining() < data_size {
            bail!(
                "stub is too large: {} bytes (limit: {})",
                data_size,
                self.remaining()
            )
        }
        unsafe {
            let ptr = self.ptr.add(self.used);
            // 拷贝数据到当前页的剩余空间
            std::ptr::copy_nonoverlapping(data.as_ptr() as *const u8, ptr, data.len() * 4);

            self.used += data.len() * 4;
            flush_icache(ptr, data_size);
            Ok(ptr as usize)
        }
    }
}
/// 写入的指令必须与 I-cache 同步后才能执行(LoongArch64/AArch64 等平台需要，
/// x86 是强一致的所以该内建在 x86 上退化为空操作)
fn flush_icache(start: *mut u8, len: usize) {
    unsafe {
        c! {(start: *mut u8, len: usize)
            __builtin___clear_cache(start, start + len);
        }
    }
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
