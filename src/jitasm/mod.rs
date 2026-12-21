// AGENT SAFETY: 我懒得手写这一大堆编码了，使用与LLVM的随机对照测试来确保它的正确
// 为 emit 后端实现的极简 LoongArch64 汇编编码器（仅覆盖 emit 后端需要的指令）

#![allow(dead_code)]

// 通用寄存器 (GR)
pub const ZERO: u32 = 0;
pub const RA: u32 = 1;
pub const TP: u32 = 2;
pub const SP: u32 = 3;
pub const A0: u32 = 4;
pub const A1: u32 = 5;
pub const A2: u32 = 6;
pub const A3: u32 = 7;
pub const A4: u32 = 8;
pub const A5: u32 = 9;
pub const A6: u32 = 10;
pub const A7: u32 = 11;
pub const T0: u32 = 12;
pub const T1: u32 = 13;
pub const T2: u32 = 14;
pub const T3: u32 = 15;
pub const T4: u32 = 16;
pub const T5: u32 = 17;
pub const T6: u32 = 18;
pub const T7: u32 = 19;
pub const T8: u32 = 20;
pub const FP: u32 = 22;
pub const S0: u32 = 23;
pub const S1: u32 = 24;
pub const S2: u32 = 25;
pub const S3: u32 = 26;
pub const S4: u32 = 27;
pub const S5: u32 = 28;
pub const S6: u32 = 29;
pub const S7: u32 = 30;
pub const S8: u32 = 31;

// 浮点寄存器 (FR)
pub const FA0: u32 = 0;
pub const FA1: u32 = 1;
pub const FA2: u32 = 2;
pub const FA3: u32 = 3;
pub const FA4: u32 = 4;
pub const FA5: u32 = 5;
pub const FA6: u32 = 6;
pub const FA7: u32 = 7;

#[derive(Default)]
pub struct LoongArch64Asm {
    pub code: Vec<u32>,
}

fn enc_3r(opc: u32, rk: u32, rj: u32, rd: u32) -> u32 {
    assert!(rk < 32 && rj < 32 && rd < 32);
    (opc << 15) | (rk << 10) | (rj << 5) | rd
}

fn enc_2ri12_signed(opc: u32, si12: i32, rj: u32, rd: u32) -> u32 {
    assert!((-2048..=2047).contains(&si12), "si12 out of range: {si12}");
    assert!(rj < 32 && rd < 32);
    (opc << 22) | (((si12 as u32) & 0xfff) << 10) | (rj << 5) | rd
}

fn enc_2ri12_unsigned(opc: u32, ui12: u32, rj: u32, rd: u32) -> u32 {
    assert!(ui12 <= 0xfff, "ui12 out of range: {ui12}");
    assert!(rj < 32 && rd < 32);
    (opc << 22) | (ui12 << 10) | (rj << 5) | rd
}

fn enc_2ri16(opc: u32, si16: i32, rj: u32, rd: u32) -> u32 {
    assert!(
        (-32768..=32767).contains(&si16),
        "si16 out of range: {si16}"
    );
    assert!(rj < 32 && rd < 32);
    (opc << 26) | (((si16 as u32) & 0xffff) << 10) | (rj << 5) | rd
}

fn enc_1ri20(opc: u32, si20: i32, rd: u32) -> u32 {
    assert!(
        (-(1 << 19)..=(1 << 19) - 1).contains(&si20),
        "si20 out of range: {si20}"
    );
    assert!(rd < 32);
    (opc << 25) | (((si20 as u32) & 0xfffff) << 5) | rd
}

impl LoongArch64Asm {
    pub fn new() -> Self {
        Self::default()
    }

    // --- 算术 / 逻辑 / 位域 ---
    pub fn add_d(&mut self, rd: u32, rj: u32, rk: u32) {
        self.code.push(enc_3r(0b00000000000100001, rk, rj, rd));
    }
    pub fn sub_d(&mut self, rd: u32, rj: u32, rk: u32) {
        self.code.push(enc_3r(0b00000000000100011, rk, rj, rd));
    }
    pub fn addi_d(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0000001011, si12, rj, rd));
    }
    pub fn or(&mut self, rd: u32, rj: u32, rk: u32) {
        self.code.push(enc_3r(0b00000000000101010, rk, rj, rd));
    }
    pub fn mov(&mut self, rd: u32, rj: u32) {
        self.or(rd, rj, ZERO);
    }
    pub fn andi(&mut self, rd: u32, rj: u32, ui12: u32) {
        self.code
            .push(enc_2ri12_unsigned(0b0000001101, ui12, rj, rd));
    }
    pub fn ori(&mut self, rd: u32, rj: u32, ui12: u32) {
        self.code
            .push(enc_2ri12_unsigned(0b0000001110, ui12, rj, rd));
    }
    pub fn bstrins_d(&mut self, rd: u32, rj: u32, msbd: u32, lsbd: u32) {
        assert!(lsbd <= msbd && msbd < 64);
        self.code
            .push(enc_2ri12_unsigned(0b0000000010, (msbd << 6) | lsbd, rj, rd));
    }
    pub fn srli_d(&mut self, rd: u32, rj: u32, ui6: u32) {
        assert!(ui6 < 64 && rj < 32 && rd < 32);
        self.code
            .push((0b0000000001000101 << 16) | (ui6 << 10) | (rj << 5) | rd);
    }

    // --- 立即数加载 ---
    pub fn lu12i_w(&mut self, rd: u32, si20: i32) {
        self.code.push(enc_1ri20(0b0001010, si20, rd));
    }
    pub fn lu32i_d(&mut self, rd: u32, si20: i32) {
        self.code.push(enc_1ri20(0b0001011, si20, rd));
    }
    pub fn lu52i_d(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0000001100, si12, rj, rd));
    }

    /// 把任意 64 位无符号立即数装进 rd (1~4 条指令)
    pub fn load_u64(&mut self, rd: u32, val: u64) {
        let sval = val as i64;
        if (-2048..=2047).contains(&sval) {
            self.addi_d(rd, ZERO, sval as i32);
            return;
        }
        let lo12 = (val & 0xfff) as u32;
        let mid20 = (((val >> 12) as i32) << 12) >> 12; // 符号扩展 20 位
        let hi20 = (((val >> 32) as i32) << 12) >> 12;
        let top12 = (((val >> 52) as i32) << 20) >> 20;

        self.lu12i_w(rd, mid20);
        if lo12 != 0 {
            self.ori(rd, rd, lo12);
        }
        if ((val as i32) as i64) as u64 != val {
            self.lu32i_d(rd, hi20);
            let sign_top = if (val >> 51) & 1 != 0 { -1 } else { 0 };
            if top12 != sign_top {
                self.lu52i_d(rd, rd, top12);
            }
        }
    }

    // --- 通用寄存器 Load / Store ---
    pub fn ld_b(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100000, si12, rj, rd));
    }
    pub fn ld_h(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100001, si12, rj, rd));
    }
    pub fn ld_w(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100010, si12, rj, rd));
    }
    pub fn ld_d(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100011, si12, rj, rd));
    }
    pub fn ld_bu(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101000, si12, rj, rd));
    }
    pub fn ld_hu(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101001, si12, rj, rd));
    }
    pub fn ld_wu(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101010, si12, rj, rd));
    }
    pub fn st_b(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100100, si12, rj, rd));
    }
    pub fn st_h(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100101, si12, rj, rd));
    }
    pub fn st_w(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100110, si12, rj, rd));
    }
    pub fn st_d(&mut self, rd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010100111, si12, rj, rd));
    }
    pub fn ldx_d(&mut self, rd: u32, rj: u32, rk: u32) {
        self.code.push(enc_3r(0b00111000000011000, rk, rj, rd));
    }
    pub fn stx_d(&mut self, rd: u32, rj: u32, rk: u32) {
        self.code.push(enc_3r(0b00111000000111000, rk, rj, rd));
    }

    // --- 浮点寄存器 Load / Store ---
    pub fn fld_s(&mut self, fd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101100, si12, rj, fd));
    }
    pub fn fld_d(&mut self, fd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101110, si12, rj, fd));
    }
    pub fn fst_s(&mut self, fd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101101, si12, rj, fd));
    }
    pub fn fst_d(&mut self, fd: u32, rj: u32, si12: i32) {
        self.code.push(enc_2ri12_signed(0b0010101111, si12, rj, fd));
    }

    // --- 跳转 / 调用 / 返回 ---
    pub fn bne(&mut self, rj: u32, rd: u32, offs16: i32) {
        assert!(
            offs16 % 4 == 0,
            "bne offset must be 4-byte aligned: {offs16}"
        );
        self.code.push(enc_2ri16(0b010111, offs16 >> 2, rj, rd));
    }
    pub fn jirl(&mut self, rd: u32, rj: u32, offs18: i32) {
        assert!(
            offs18 % 4 == 0,
            "jirl offset must be 4-byte aligned: {offs18}"
        );
        self.code.push(enc_2ri16(0b010011, offs18 >> 2, rj, rd));
    }
    pub fn call_reg(&mut self, rj: u32) {
        self.jirl(RA, rj, 0);
    }
    pub fn ret(&mut self) {
        self.jirl(ZERO, RA, 0);
    }

    /// rd = rj + imm（si12 内 1 条 addi.d，否则借 tmp 加载立即数后 add.d）
    pub fn add_imm(&mut self, rd: u32, rj: u32, imm: i64, tmp: u32) {
        if (-2048..=2047).contains(&imm) {
            self.addi_d(rd, rj, imm as i32);
        } else {
            assert_ne!(tmp, rj);
            self.load_u64(tmp, imm as u64);
            self.add_d(rd, rj, tmp);
        }
    }

    /// rd = *(u64*)(base + off)（si12 内 1 条 ld.d，否则借 tmp 用 ldx.d）
    pub fn ld_d_off(&mut self, rd: u32, base: u32, off: i64, tmp: u32) {
        if (-2048..=2047).contains(&off) {
            self.ld_d(rd, base, off as i32);
        } else {
            assert_ne!(tmp, base);
            self.load_u64(tmp, off as u64);
            self.ldx_d(rd, base, tmp);
        }
    }

    /// *(u64*)(base + off) = src（si12 内 1 条 st.d，否则借 tmp 用 stx.d）
    pub fn st_d_off(&mut self, src: u32, base: u32, off: i64, tmp: u32) {
        if (-2048..=2047).contains(&off) {
            self.st_d(src, base, off as i32);
        } else {
            assert_ne!(tmp, base);
            assert_ne!(tmp, src);
            self.load_u64(tmp, off as u64);
            self.stx_d(src, base, tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn reg(&mut self) -> u32 {
            (self.next() % 32) as u32
        }
        fn si12(&mut self) -> i32 {
            ((self.next() % 4096) as i32) - 2048
        }
        fn ui12(&mut self) -> u32 {
            (self.next() % 4096) as u32
        }
        fn si20(&mut self) -> i32 {
            ((self.next() % (1 << 20)) as i32) - (1 << 19)
        }
        fn jirl_offs(&mut self) -> i32 {
            (((self.next() % 65536) as i32) - 32768) * 4
        }
    }

    fn assemble_with_llvm(asm_text: &str) -> Vec<u32> {
        let mut child = Command::new("llvm-mc")
            .args(["--triple=loongarch64", "--show-encoding"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn llvm-mc");
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(asm_text.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "llvm-mc failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let mut words = Vec::new();
        for line in stdout.lines() {
            let Some((_, enc)) = line.split_once("# encoding: [") else {
                continue;
            };
            let hex = enc.trim_end_matches(']');
            let bytes: Vec<u8> = hex
                .split(',')
                .map(|b| u8::from_str_radix(b.trim().trim_start_matches("0x"), 16).unwrap())
                .collect();
            assert_eq!(bytes.len(), 4);
            words.push(u32::from_le_bytes(bytes.try_into().unwrap()));
        }
        words
    }

    #[test]
    fn random_diff_against_llvm_mc() {
        let mut rng = Rng(0x5eed_cafe_1234_5678);
        let mut a = LoongArch64Asm::new();
        let mut lines = Vec::new();

        macro_rules! emit {
            ($text:expr, $call:expr) => {
                lines.push($text);
                $call;
            };
        }

        for _ in 0..64 {
            let (rd, rj, rk) = (rng.reg(), rng.reg(), rng.reg());
            let (si12, ui12, si20, offs) = (rng.si12(), rng.ui12(), rng.si20(), rng.jirl_offs());
            let a_bit = (rng.next() % 64) as u32;
            let b_bit = (rng.next() % 64) as u32;
            let (lsbd, msbd) = (a_bit.min(b_bit), a_bit.max(b_bit));

            emit!(format!("add.d $r{rd}, $r{rj}, $r{rk}"), a.add_d(rd, rj, rk));
            emit!(format!("sub.d $r{rd}, $r{rj}, $r{rk}"), a.sub_d(rd, rj, rk));
            emit!(
                format!("addi.d $r{rd}, $r{rj}, {si12}"),
                a.addi_d(rd, rj, si12)
            );
            emit!(format!("or $r{rd}, $r{rj}, $r{rk}"), a.or(rd, rj, rk));
            emit!(format!("or $r{rd}, $r{rj}, $r0"), a.mov(rd, rj));
            emit!(format!("andi $r{rd}, $r{rj}, {ui12}"), a.andi(rd, rj, ui12));
            emit!(format!("ori $r{rd}, $r{rj}, {ui12}"), a.ori(rd, rj, ui12));
            emit!(
                format!("bstrins.d $r{rd}, $r{rj}, {msbd}, {lsbd}"),
                a.bstrins_d(rd, rj, msbd, lsbd)
            );
            emit!(
                format!("srli.d $r{rd}, $r{rj}, {a_bit}"),
                a.srli_d(rd, rj, a_bit)
            );
            emit!(format!("lu12i.w $r{rd}, {si20}"), a.lu12i_w(rd, si20));
            emit!(format!("lu32i.d $r{rd}, {si20}"), a.lu32i_d(rd, si20));
            emit!(
                format!("lu52i.d $r{rd}, $r{rj}, {si12}"),
                a.lu52i_d(rd, rj, si12)
            );
            emit!(format!("ld.b $r{rd}, $r{rj}, {si12}"), a.ld_b(rd, rj, si12));
            emit!(format!("ld.h $r{rd}, $r{rj}, {si12}"), a.ld_h(rd, rj, si12));
            emit!(format!("ld.w $r{rd}, $r{rj}, {si12}"), a.ld_w(rd, rj, si12));
            emit!(format!("ld.d $r{rd}, $r{rj}, {si12}"), a.ld_d(rd, rj, si12));
            emit!(
                format!("ld.bu $r{rd}, $r{rj}, {si12}"),
                a.ld_bu(rd, rj, si12)
            );
            emit!(
                format!("ld.hu $r{rd}, $r{rj}, {si12}"),
                a.ld_hu(rd, rj, si12)
            );
            emit!(
                format!("ld.wu $r{rd}, $r{rj}, {si12}"),
                a.ld_wu(rd, rj, si12)
            );
            emit!(format!("st.b $r{rd}, $r{rj}, {si12}"), a.st_b(rd, rj, si12));
            emit!(format!("st.h $r{rd}, $r{rj}, {si12}"), a.st_h(rd, rj, si12));
            emit!(format!("st.w $r{rd}, $r{rj}, {si12}"), a.st_w(rd, rj, si12));
            emit!(format!("st.d $r{rd}, $r{rj}, {si12}"), a.st_d(rd, rj, si12));
            emit!(format!("ldx.d $r{rd}, $r{rj}, $r{rk}"), a.ldx_d(rd, rj, rk));
            emit!(format!("stx.d $r{rd}, $r{rj}, $r{rk}"), a.stx_d(rd, rj, rk));
            emit!(
                format!("fld.s $f{rd}, $r{rj}, {si12}"),
                a.fld_s(rd, rj, si12)
            );
            emit!(
                format!("fld.d $f{rd}, $r{rj}, {si12}"),
                a.fld_d(rd, rj, si12)
            );
            emit!(
                format!("fst.s $f{rd}, $r{rj}, {si12}"),
                a.fst_s(rd, rj, si12)
            );
            emit!(
                format!("fst.d $f{rd}, $r{rj}, {si12}"),
                a.fst_d(rd, rj, si12)
            );
            emit!(format!("jirl $r{rd}, $r{rj}, {offs}"), a.jirl(rd, rj, offs));
        }

        let expected = assemble_with_llvm(&lines.join("\n"));
        assert_eq!(a.code.len(), expected.len());
        for (i, (&got, &want)) in a.code.iter().zip(&expected).enumerate() {
            assert_eq!(
                got, want,
                "mismatch at insn #{i} ({}): got {got:#010x}, llvm {want:#010x}",
                lines[i]
            );
        }
    }

    #[test]
    fn load_u64_random_and_boundary_semantics() {
        let mut rng = Rng(0xdead_beef_9876_5432);
        let mut cases = vec![
            0u64,
            1,
            2047,
            2048,
            u64::MAX,
            (-2048i64) as u64,
            (-2049i64) as u64,
            0x7fff_ffff,
            0x8000_0000,
            0xffff_ffff,
            0x0007_ffff_ffff_ffff,
            0x0008_0000_0000_0000,
            0xfff8_0000_0000_0000,
            0x0000_7fff_ffff_f000,
        ];
        for _ in 0..500 {
            cases.push(rng.next());
        }

        for val in cases {
            let mut a = LoongArch64Asm::new();
            a.load_u64(T0, val);
            // 极简解码器模拟这 5 条指令的执行效果
            let mut reg = 0xaaaa_aaaa_aaaa_aaaau64;
            for &insn in &a.code {
                let rd = insn & 0x1f;
                assert_eq!(rd, T0);
                let op10 = insn >> 22;
                let op7 = insn >> 25;
                if op10 == 0b0000001011 {
                    // addi.d rd, zero, si12
                    assert_eq!((insn >> 5) & 0x1f, ZERO);
                    let si12 = (((insn >> 10) & 0xfff) as i32) << 20 >> 20;
                    reg = si12 as i64 as u64;
                } else if op7 == 0b0001010 {
                    // lu12i.w rd, si20
                    let si20 = (((insn >> 5) & 0xfffff) as i32) << 12 >> 12;
                    reg = ((si20 << 12) as i64) as u64;
                } else if op10 == 0b0000001110 {
                    // ori rd, rd, ui12
                    assert_eq!((insn >> 5) & 0x1f, T0);
                    let ui12 = ((insn >> 10) & 0xfff) as u64;
                    reg |= ui12;
                } else if op7 == 0b0001011 {
                    // lu32i.d rd, si20 -> bits[51:32] = si20, bits[63:52] = sign_ext(si20[19])
                    let si20 = (((insn >> 5) & 0xfffff) as i64) << 44 >> 44;
                    reg = (reg & 0xffff_ffff) | ((si20 as u64) << 32);
                } else if op10 == 0b0000001100 {
                    // lu52i.d rd, rd, si12 -> bits[63:52] = si12
                    assert_eq!((insn >> 5) & 0x1f, T0);
                    let top12 = ((insn >> 10) & 0xfff) as u64;
                    reg = (reg & 0x000f_ffff_ffff_ffff) | (top12 << 52);
                } else {
                    panic!("unexpected insn {insn:#010x} for val {val:#018x}");
                }
            }
            assert_eq!(reg, val, "load_u64 failed for {val:#018x}, got {reg:#018x}");
        }
    }
}
