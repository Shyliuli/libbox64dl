// LoongArch64 寄存器约定 (仅支持 Host 原生 ABI -> Guest x86-64 ABI):
//   s0 = emu* (x64emu_t*，跨 DynaCall 保存)
//   s1 = old_guest_sp (跨 DynaCall 保存)
//   s2 = sret_ptr (宿主传入的 sret 指针，或宿主栈上临时返回缓冲地址)
//   s3 = guest_sp (alloc_stack 后缓存，供 arg_to_stack 使用)
//   t0~t3= caller-saved 临时寄存器

use std::collections::HashMap;

use abi_plan::{ABI, Allocation, CFunc, CallPlan, Loc, Place, Register, X64Register, abi_plan_gen};
use anyhow::{Context, Result, ensure};
use cinline::c;

use super::{CallBackend, is_xmm, lower_call};
use crate::capi::bindings::DynaCall;
use crate::capi::{LibHandle, emu_regs_offset, emu_xmm_offset, free};
use crate::jitasm::*;

fn emu_reg_offset(reg: Register) -> usize {
    if is_xmm(reg) {
        let i = (reg - X64Register::Xmm0 as u32) as usize;
        unsafe { emu_xmm_offset() + i * 16 }
    } else {
        unsafe { emu_regs_offset() + (reg as usize) * 8 }
    }
}


struct EmitBackend<'a> {
    host_args: &'a [Place],
    host_ret: Place,
    guest_ret: Place,
    func: usize, // guest 目标函数地址
    frame_size: usize,
    asm: LoongArch64Asm,
}


impl<'a> EmitBackend<'a> {
    fn new(host_args: &'a [Place], host_ret: Place, guest_ret: Place, func: usize) -> Self {
        // 在host不是sret，而guest是sret时，我们需要一个临时的栈上空间来保存返回值
        let temp_sret = if matches!(guest_ret.alloc, Allocation::Indirect(_))
            && matches!(host_ret.alloc, Allocation::Direct { .. })
        {
            guest_ret.size
        } else {
            0
        };
        // 40B 保存 ra, s0..s3，加temp_sret,16字节对齐
        let frame_size = (40 + temp_sret + 15) & !15;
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
    fn emit_get_emu(&mut self) {
        // 在initial-exec TLS中，emu的偏移是固定的，可以直接计算
        let tp_off: isize = unsafe { crate::capi::box64_state_tp_offset() };
        // 把TP+tp_off 的值加载到 S0
        if (-2048..=2047).contains(&tp_off) {
            self.asm.ld_d(S0, TP, tp_off as i32);
        } else {
            self.asm.load_u64(T0, tp_off as u64);
            self.asm.ldx_d(S0, TP, T0);
        }
    }

    fn emit_prologue(&mut self) {
        let f = self.frame_size as i32;
        assert!(f <= 2032);
        // push callee寄存器
        self.asm.addi_d(SP, SP, -f);
        self.asm.st_d(RA, SP, f - 8);
        self.asm.st_d(S0, SP, f - 16);
        self.asm.st_d(S1, SP, f - 24);
        self.asm.st_d(S2, SP, f - 32);
        self.asm.st_d(S3, SP, f - 40);
        // 将box64state地址放到s0
        self.emit_get_emu();
        // S2: S2即为Host Sret的地址
        match (self.host_ret.alloc, self.guest_ret.alloc) {
            // host是sret，则让guest将值写入*A0(即S2的地址复制自A0)
            (Allocation::Indirect(_), _) => self.asm.mov(S2, A0),
            // host不是sret，则在栈上临时开一段空间(根据x64规范最多16字节)，然后在epilogue将其复制到对应寄存器
            (Allocation::Direct { .. }, Allocation::Indirect(_)) => self.asm.mov(S2, SP),
            _ => {}
        }
    }

    fn emit_epilogue(&mut self) {
        // host为direct，guest为sret,则需要把临时在栈上的sret值复制给对应寄存器
        if matches!(
            (self.host_ret.alloc, self.guest_ret.alloc),
            (Allocation::Direct { .. }, Allocation::Indirect(_))
        ) {
            self.emit_copy_ret(S2, 0, 0, self.guest_ret.size);
        }
        // pop....
        self.asm.ld_d(S0, SP, self.frame_size as i32 - 16);
        self.asm.ld_d(S1, SP, self.frame_size as i32 - 24);
        self.asm.ld_d(S2, SP, self.frame_size as i32 - 32);
        self.asm.ld_d(S3, SP, self.frame_size as i32 - 40);
        self.asm.ld_d(RA, SP, self.frame_size as i32 - 8);
        self.asm.addi_d(SP, SP, self.frame_size as i32);
        // jmp ra
        self.asm.jirl(ZERO, RA, 0);
    }

    fn ld_d_off(&mut self, dst: u32, base: u32, off: usize) {
        if off <= 2047 {
            self.asm.ld_d(dst, base, off as i32);
        } else {
            self.asm.load_u64(T0, off as u64);
            self.asm.ldx_d(dst, base, T0);
        }
    }

    fn st_d_off(&mut self, val: u32, base: u32, off: usize) {
        if off <= 2047 {
            self.asm.st_d(val, base, off as i32);
        } else {
            self.asm.load_u64(T0, off as u64);
            self.asm.stx_d(val, base, T0);
        }
    }

    fn addr_for(&mut self, base: u32, off: usize, tmp: u32) -> (u32, i32) {
        if off <= 2047 { return (base, off as i32); }
        self.asm.load_u64(tmp, off as u64);
        self.asm.add_d(tmp, base, tmp);
        (tmp, 0)
    }

    fn emit_mem_copy(&mut self, sb: u32, mut so: usize, db: u32, mut doff: usize, mut len: usize) {
        while len > 0 {
            let (sr, si) = self.addr_for(sb, so, T0);
            let (dr, di) = self.addr_for(db, doff, T3);
            let step = match len {
                8.. => { self.asm.ld_d(T2, sr, si); self.asm.st_d(T2, dr, di); 8 }
                4.. => { self.asm.ld_w(T2, sr, si); self.asm.st_w(T2, dr, di); 4 }
                2.. => { self.asm.ld_h(T2, sr, si); self.asm.st_h(T2, dr, di); 2 }
                _ => { self.asm.ld_b(T2, sr, si); self.asm.st_b(T2, dr, di); 1 }
            };
            so += step; doff += step; len -= step;
        }
    }

    // 把宿主第 idx 个参数的 [arg_off .. arg_off + size] 写到 guest 内存 [dst_base + dst_off]
    fn emit_copy_arg(
        &mut self,
        idx: usize,
        arg_off: usize,
        dst_base: u32,
        dst_off: usize,
        size: usize,
    ) {
        match self.host_args[idx].alloc {
            Allocation::Void => {}
            Allocation::Indirect(loc) => {
                let src = match loc {
                    Loc::Reg(r) => { assert!(r < 8); A0 + r }
                    Loc::Stack(off) => { self.ld_d_off(T1, SP, self.frame_size + off); T1 }
                };
                self.emit_mem_copy(src, arg_off, dst_base, dst_off, size);
            }
            Allocation::Direct { pieces, len } => {
                for p in &pieces[..len as usize] {
                    let (lo, hi) = (arg_off.max(p.offset), (arg_off + size).min(p.offset + p.size));
                    if lo >= hi { continue; }
                    let (n, s_off, d_off) = (hi - lo, lo - p.offset, dst_off + (lo - arg_off));
                    match p.loc {
                        Loc::Stack(off) => self.emit_mem_copy(SP, self.frame_size + off + s_off, dst_base, d_off, n),
                        Loc::Reg(r) if r >= 8 => {
                            assert!(s_off == 0);
                            let (db, di) = self.addr_for(dst_base, d_off, T0);
                            match n {
                                4 => self.asm.fst_s(FA0 + r - 8, db, di),
                                8 => self.asm.fst_d(FA0 + r - 8, db, di),
                                _ => unreachable!(),
                            }
                        }
                        Loc::Reg(r) => {
                            if s_off == 0 { self.asm.mov(T1, A0 + r); }
                            else { self.asm.srli_d(T1, A0 + r, (s_off * 8) as u32); }
                            let (mut rem, mut cur) = (n, d_off);
                            while rem > 0 {
                                let (db, di) = self.addr_for(dst_base, cur, T0);
                                let step = match rem {
                                    8 => { self.asm.st_d(T1, db, di); 8 }
                                    4.. => { self.asm.st_w(T1, db, di); 4 }
                                    2.. => { self.asm.st_h(T1, db, di); 2 }
                                    _ => { self.asm.st_b(T1, db, di); 1 }
                                };
                                rem -= step; cur += step;
                                if rem > 0 { self.asm.srli_d(T1, T1, (step * 8) as u32); }
                            }
                        }
                    }
                }
            }
        }
    }

    // 从 guest 内存 [src_base + src_off] 写回宿主返回值 (Direct -> a0/a1/fa0/fa1; Indirect -> [s2 + ret_off])
    fn emit_copy_ret(&mut self, src_base: u32, src_off: usize, ret_off: usize, size: usize) {
        match self.host_ret.alloc {
            Allocation::Void => {}
            Allocation::Indirect(_) => self.emit_mem_copy(src_base, src_off, S2, ret_off, size),
            Allocation::Direct { pieces, len } => {
                for p in &pieces[..len as usize] {
                    let (lo, hi) = (ret_off.max(p.offset), (ret_off + size).min(p.offset + p.size));
                    if lo >= hi { continue; }
                    let (n, s_off, d_in) = (hi - lo, src_off + (lo - ret_off), lo - p.offset);
                    match p.loc {
                        Loc::Stack(_) => unreachable!("host ret cannot be stack"),
                        Loc::Reg(r) if r >= 8 => {
                            assert!(d_in == 0);
                            let (sb, si) = self.addr_for(src_base, s_off, T0);
                            match n {
                                4 => self.asm.fld_s(FA0 + r - 8, sb, si),
                                8 => self.asm.fld_d(FA0 + r - 8, sb, si),
                                _ => unreachable!(),
                            }
                        }
                        Loc::Reg(r) => {
                            let gr = A0 + r;
                            if n == 8 {
                                assert!(d_in == 0);
                                let (sb, si) = self.addr_for(src_base, s_off, T0);
                                self.asm.ld_d(gr, sb, si);
                                continue;
                            }
                            if d_in == 0 { self.asm.mov(gr, ZERO); }
                            let (mut rem, mut cur_s, mut bit) = (n, s_off, (d_in * 8) as u32);
                            while rem > 0 {
                                let (sb, si) = self.addr_for(src_base, cur_s, T0);
                                let step = match rem {
                                    4.. => { self.asm.ld_wu(T1, sb, si); 4 }
                                    2.. => { self.asm.ld_hu(T1, sb, si); 2 }
                                    _ => { self.asm.ld_bu(T1, sb, si); 1 }
                                };
                                self.asm.bstrins_d(gr, T1, bit + (step * 8) as u32 - 1, bit);
                                rem -= step; cur_s += step; bit += (step * 8) as u32;
                            }
                        }
                    }
                }
            }
        }
    }
}
impl CallBackend for EmitBackend<'_> {
    fn alloc_stack(&mut self, size: u64) {
        let rsp_off = emu_reg_offset(X64Register::Rsp.into());
        self.ld_d_off(S1, S0, rsp_off);
        if size == 0 {
            self.asm.mov(S3, S1);
        } else if size <= 2048 {
            self.asm.addi_d(S3, S1, -(size as i32));
        } else {
            self.asm.load_u64(T0, size);
            self.asm.sub_d(S3, S1, T0);
        }
        // 16 字节向下对齐
        self.asm.bstrins_d(S3, ZERO, 3, 0);
        self.st_d_off(S3, S0, rsp_off);
    }

    fn restore_stack(&mut self) {
        let rsp_off = emu_reg_offset(X64Register::Rsp.into());
        self.st_d_off(S1, S0, rsp_off);
    }

    fn setup_sret(&mut self) {
        let rdi_off = emu_reg_offset(X64Register::Rdi.into());
        self.st_d_off(S2, S0, rdi_off);
    }

    fn arg_to_stack(&mut self, idx: usize, offset: usize, size: usize) {
        self.emit_copy_arg(idx, 0, S3, offset, size);
    }

    fn arg_to_reg(&mut self, idx: usize, reg: Register, byte_off: usize, size: usize) {
        let reg_off = emu_reg_offset(reg);
        self.st_d_off(ZERO, S0, reg_off);
        if is_xmm(reg) {
            self.st_d_off(ZERO, S0, reg_off + 8);
        }
        self.emit_copy_arg(idx, byte_off, S0, reg_off, size);
    }

    fn call(&mut self) {
        self.asm.mov(A0, S0);
        self.asm.load_u64(A1, self.func as u64);
        self.asm.mov(A2, ZERO);
        self.asm.load_u64(T0, DynaCall as *const () as usize as u64);
        self.asm.call_reg(T0);
    }

    fn ret_from_reg(&mut self, reg: Register, byte_off: usize, size: usize) {
        let reg_off = emu_reg_offset(reg);
        self.emit_copy_ret(S0, reg_off, byte_off, size);
    }
}

/// 为函数生成Stub
///
/// host 侧按 LoongArch64 LP64D 收参，guest 侧按 x86-64 SysV 布置寄存器/栈，
/// 两侧都用 `abi_plan_gen` 算出的 Loc 描述驱动 `EmitBackend` 生成机器码。
fn emit_plan(cache: &mut StubCache, func: usize, cfunc: CFunc) -> Result<StubPtr> {
    let mut host_plan: CallPlan = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::LoongArch64Lp64d, cfunc, &mut host_plan);
    ensure!(
        status == 0,
        "abi_plan_gen(host) failed with status {status}"
    );

    let mut guest_plan: CallPlan = unsafe { std::mem::zeroed() };
    let status = abi_plan_gen(ABI::X86_64Sysv, cfunc, &mut guest_plan);
    if status != 0 {
        unsafe { free(host_plan.args.cast()) };
        anyhow::bail!("abi_plan_gen(guest) failed with status {status}");
    }

    let host_args = if host_plan.args_len == 0 {
        &[][..]
    } else {
        // SAFETY: abi_plan_gen 成功时保证 args 指向 args_len 个合法 Place
        unsafe { core::slice::from_raw_parts(host_plan.args, host_plan.args_len) }
    };
    let guest_args = if guest_plan.args_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(guest_plan.args, guest_plan.args_len) }
    };

    let mut b = EmitBackend::new(host_args, host_plan.ret, guest_plan.ret, func);
    b.emit_prologue();
    lower_call(&guest_plan, guest_args, &mut b);
    b.emit_epilogue();
    let emitted = cache.emit_to_stub(b.code());
    // plan.args 由 abi_plan 内部 malloc 分配，必须释放
    unsafe {
        free(host_plan.args.cast());
        free(guest_plan.args.cast());
    }
    Ok(StubPtr(emitted? as *const u8))
}

#[derive(Clone, Copy)]
#[repr(transparent)]
pub(crate) struct StubPtr(pub(crate) *const u8);
// SAFETY: 指向只读 RX 代码页，跨线程只读共享
unsafe impl Send for StubPtr {}
unsafe impl Sync for StubPtr {}

#[derive(Default)]
pub(crate) struct StubCache {
    pub(crate) map: HashMap<usize, StubPtr>,
    code_page: Vec<CodePage>,
}
// 一个CodePage的字节数
const STUB_CACHE_PAGE_SIZE: usize = 1024 * 64;
impl StubCache {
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
        let bytes = data.len().checked_mul(4).context("stub size overflow")?;
        ensure!(
            bytes <= self.remaining(),
            "code page is full: need {bytes} bytes, only {} left",
            self.remaining()
        );
        let start = unsafe { self.ptr.add(self.used) };
        if !data.is_empty() {
            // SAFETY: 前面已保证剩余空间够 bytes，copy_nonoverlapping 的元素个数是 u32 个数
            // 而不是字节数(传字节数会写坏页外的内存)
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), start.cast::<u32>(), data.len())
            };
        }
        self.used += bytes;
        flush_icache(start, bytes);
        Ok(start as usize)
    }
}

/// 写入的指令必须与 I-cache 同步后才能执行(LoongArch64/AArch64 等平台需要，
/// x86 是强一致的所以该内建在 x86 上退化为空操作)
fn flush_icache(start: *mut u8, len: usize) {
    if len == 0 || start.is_null() {
        return;
    }
    unsafe {
        c! {(start: *mut u8, len: usize)
            __builtin___clear_cache((char*)start, (char*)start + len);
        };
    }
}

/// func: 不支持变参！
/// 变参函数无法通过当前基于指针的HashTable获得唯一合法Stub.
/// 应该考虑，如果这一变参函数频繁被调用，则设置独立的接口(TODO)
/// 对于简单的日志等，使用runtime_nojit是个好的选择
pub(crate) fn box64dl_try_get_stub(handle: &LibHandle, func: usize, cfunc: CFunc) -> StubPtr {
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
            eprintln!("box64dl: failed to emit stub for guest func {func:#x}: {e:#}");
            StubPtr(std::ptr::null())
        }
    }
}
