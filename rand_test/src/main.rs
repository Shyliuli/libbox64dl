// AGENT SAFETY: 随机测试，agent自动生成

use std::collections::HashMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq, Hash)]
enum Ty {
    Void,
    Int { bytes: usize, signed: bool },
    Float { bytes: usize },
    Ptr,
    Struct(Vec<Ty>),
    Union(Vec<Ty>),
    Array { elem: Box<Ty>, len: usize },
}

#[derive(Clone)]
enum Val {
    Void,
    Int(u64),
    F32(u32),
    F64(u64),
    Ptr(u64),
    Struct(Vec<Val>),
    Union { active: usize, val: Box<Val> },
    Array(Vec<Val>),
}

#[derive(Clone)]
struct Case {
    id: usize,
    seed: u64,
    args: Vec<(Ty, Val)>,
    ret: (Ty, Val),
}

#[derive(Clone)]
enum FailKind {
    Plan(i32, String),
    Arg(usize),
    Ret,
    Crash(Option<i32>, Option<i32>),
    Compile(String),
}

impl std::fmt::Display for FailKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FailKind::Plan(st, msg) => write!(f, "Plan(status={st}, msg={msg})"),
            FailKind::Arg(idx) => write!(f, "Arg(mismatch at arg {idx})"),
            FailKind::Ret => write!(f, "Ret(return value mismatch)"),
            FailKind::Crash(code, sig) => write!(f, "Crash(code={code:?}, signal={sig:?})"),
            FailKind::Compile(msg) => write!(f, "Compile({msg})"),
        }
    }
}

impl FailKind {
    fn same_class(&self, other: &Self) -> bool {
        match (self, other) {
            (FailKind::Plan(a, _), FailKind::Plan(b, _)) => a == b,
            (FailKind::Arg(_), FailKind::Arg(_)) => true,
            (FailKind::Ret, FailKind::Ret) => true,
            (FailKind::Crash(c1, s1), FailKind::Crash(c2, s2)) => c1 == c2 && s1 == s2,
            (FailKind::Compile(_), FailKind::Compile(_)) => true,
            _ => false,
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: usize, hi_incl: usize) -> usize {
        assert!(lo <= hi_incl);
        lo + (self.next_u64() as usize % (hi_incl - lo + 1))
    }

    fn pct(&mut self, p: usize) -> bool {
        (self.next_u64() % 100) < p as u64
    }
}

fn gen_scalar_ty(rng: &mut Rng) -> Ty {
    match rng.range(0, 9) {
        0..=4 => Ty::Int {
            bytes: 1usize << rng.range(0, 3),
            signed: rng.pct(50),
        },
        5..=7 => Ty::Float {
            bytes: if rng.pct(50) { 4 } else { 8 },
        },
        _ => Ty::Ptr,
    }
}

fn gen_ty(rng: &mut Rng, depth: usize, budget: &mut usize, allow_array: bool) -> Ty {
    if depth >= 3 || *budget <= 1 || rng.pct(55) {
        *budget = budget.saturating_sub(1);
        return gen_scalar_ty(rng);
    }
    let choice = if allow_array {
        rng.range(0, 2)
    } else {
        rng.range(0, 1)
    };
    match choice {
        0 => {
            let n = rng.range(1, 5).min(*budget).max(1);
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                if *budget == 0 {
                    break;
                }
                fields.push(gen_ty(rng, depth + 1, budget, true));
            }
            if fields.is_empty() {
                fields.push(gen_scalar_ty(rng));
            }
            Ty::Struct(fields)
        }
        1 => {
            let n = rng.range(1, 4).min(*budget).max(1);
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                if *budget == 0 {
                    break;
                }
                fields.push(gen_ty(rng, depth + 1, budget, true));
            }
            if fields.is_empty() {
                fields.push(gen_scalar_ty(rng));
            }
            Ty::Union(fields)
        }
        _ => {
            let len = rng.range(1, 4);
            let elem = gen_ty(rng, depth + 1, budget, true);
            Ty::Array {
                elem: Box::new(elem),
                len,
            }
        }
    }
}

fn gen_val(rng: &mut Rng, ty: &Ty) -> Val {
    match ty {
        Ty::Void => Val::Void,
        Ty::Int { bytes, .. } => {
            let v = match rng.range(0, 7) {
                0 => 0,
                1 => u64::MAX,
                2 => 1,
                3 => 1u64 << (bytes * 8 - 1),
                4 => (1u64 << (bytes * 8 - 1)) - 1,
                _ => rng.next_u64(),
            };
            let mask = if *bytes == 8 {
                u64::MAX
            } else {
                (1u64 << (bytes * 8)) - 1
            };
            Val::Int(v & mask)
        }
        Ty::Float { bytes: 4 } => {
            let bits = match rng.range(0, 8) {
                0 => 0x0000_0000,
                1 => 0x8000_0000,
                2 => 0x7f80_0000,
                3 => 0xff80_0000,
                4 => 0x7fc0_1234,
                5 => 0x0000_0001,
                _ => {
                    let u = rng.next_u64() as u32;
                    if (u & 0x7f80_0000) == 0x7f80_0000 {
                        u | 0x0040_0000
                    } else {
                        u
                    }
                }
            };
            Val::F32(bits)
        }
        Ty::Float { bytes: 8 } => {
            let bits = match rng.range(0, 8) {
                0 => 0x0000_0000_0000_0000,
                1 => 0x8000_0000_0000_0000,
                2 => 0x7ff0_0000_0000_0000,
                3 => 0xfff0_0000_0000_0000,
                4 => 0x7ff8_0000_0000_1234,
                5 => 0x0000_0000_0000_0001,
                _ => {
                    let u = rng.next_u64();
                    if (u & 0x7ff0_0000_0000_0000) == 0x7ff0_0000_0000_0000 {
                        u | 0x0008_0000_0000_0000
                    } else {
                        u
                    }
                }
            };
            Val::F64(bits)
        }
        Ty::Float { bytes } => panic!("unsupported float width {bytes}"),
        Ty::Ptr => Val::Ptr(0x1000 + (rng.next_u64() & 0x0000_7fff_ffff_fff0)),
        Ty::Struct(fields) => Val::Struct(fields.iter().map(|f| gen_val(rng, f)).collect()),
        Ty::Union(fields) => {
            let active = rng.range(0, fields.len() - 1);
            Val::Union {
                active,
                val: Box::new(gen_val(rng, &fields[active])),
            }
        }
        Ty::Array { elem, len } => Val::Array((0..*len).map(|_| gen_val(rng, elem)).collect()),
    }
}

fn gen_case(base_seed: u64, id: usize) -> Case {
    let mut r = Rng(base_seed ^ (id as u64).wrapping_mul(0x9e3779b97f4a7c15));
    let seed = r.next_u64();
    let mut rng = Rng(seed);
    let args_len = rng.range(0, 16);
    let mut args = Vec::with_capacity(args_len);
    for _ in 0..args_len {
        let mut budget = 16;
        let ty = gen_ty(&mut rng, 0, &mut budget, false);
        let val = gen_val(&mut rng, &ty);
        args.push((ty, val));
    }
    let ret = if rng.pct(25) {
        (Ty::Void, Val::Void)
    } else {
        let mut budget = 16;
        let ty = gen_ty(&mut rng, 0, &mut budget, false);
        let val = gen_val(&mut rng, &ty);
        (ty, val)
    };
    Case { id, seed, args, ret }
}

struct TypeTable {
    map: HashMap<Ty, String>,
    defs: Vec<String>,
}

impl TypeTable {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            defs: Vec::new(),
        }
    }

    fn intern(&mut self, ty: &Ty) {
        match ty {
            Ty::Void | Ty::Int { .. } | Ty::Float { .. } | Ty::Ptr => {}
            Ty::Array { elem, .. } => self.intern(elem),
            Ty::Struct(fields) | Ty::Union(fields) => {
                for f in fields {
                    self.intern(f);
                }
                if self.map.contains_key(ty) {
                    return;
                }
                let name = format!("T_{}", self.defs.len());
                let kw = if matches!(ty, Ty::Struct(_)) {
                    "struct"
                } else {
                    "union"
                };
                let mut def = format!("typedef {kw} {{\n");
                for (i, f) in fields.iter().enumerate() {
                    let decl = self.c_decl(f, &format!("f{i}"));
                    writeln!(def, "    {decl};").unwrap();
                }
                writeln!(def, "}} {name};").unwrap();
                self.map.insert(ty.clone(), name);
                self.defs.push(def);
            }
        }
    }

    fn c_decl(&self, ty: &Ty, name: &str) -> String {
        match ty {
            Ty::Void => format!("void {name}"),
            Ty::Int { bytes, signed } => {
                let prefix = if *signed { "int" } else { "uint" };
                format!("{prefix}{}_t {name}", bytes * 8)
            }
            Ty::Float { bytes: 4 } => format!("float {name}"),
            Ty::Float { bytes: 8 } => format!("double {name}"),
            Ty::Float { bytes } => panic!("unsupported float width {bytes}"),
            Ty::Ptr => format!("void *{name}"),
            Ty::Struct(_) | Ty::Union(_) => format!("{} {name}", self.map[ty]),
            Ty::Array { elem, len } => self.c_decl(elem, &format!("{name}[{len}]")),
        }
    }

    fn c_type_only(&self, ty: &Ty) -> String {
        self.c_decl(ty, "").trim().to_string()
    }
}

fn c_val_expr(val: &Val, ty: &Ty) -> String {
    match (ty, val) {
        (Ty::Void, Val::Void) => String::new(),
        (Ty::Int { bytes, signed }, Val::Int(v)) => {
            let bits = bytes * 8;
            let suffix = if *bytes == 8 { "ULL" } else { "U" };
            if *signed {
                format!("(int{bits}_t)(uint{bits}_t)0x{v:x}{suffix}")
            } else {
                format!("(uint{bits}_t)0x{v:x}{suffix}")
            }
        }
        (Ty::Float { bytes: 4 }, Val::F32(u)) => format!("mk_f32(0x{u:08x}U)"),
        (Ty::Float { bytes: 8 }, Val::F64(u)) => format!("mk_f64(0x{u:016x}ULL)"),
        (Ty::Ptr, Val::Ptr(p)) => format!("(void *)(uintptr_t)0x{p:x}ULL"),
        (Ty::Struct(fields), Val::Struct(vals)) => {
            let inner: Vec<String> = fields
                .iter()
                .zip(vals)
                .map(|(ft, fv)| c_val_expr(fv, ft))
                .collect();
            format!("{{ {} }}", inner.join(", "))
        }
        (Ty::Union(fields), Val::Union { active, val }) => {
            let expr = c_val_expr(val, &fields[*active]);
            format!("{{ .f{active} = {expr} }}")
        }
        (Ty::Array { elem, .. }, Val::Array(vals)) => {
            let inner: Vec<String> = vals.iter().map(|v| c_val_expr(v, elem)).collect();
            format!("{{ {} }}", inner.join(", "))
        }
        _ => panic!("type/value mismatch in c_val_expr"),
    }
}

fn emit_leaf_cmp(
    out: &mut String,
    indent: &str,
    ty: &Ty,
    val: &Val,
    lhs: &str,
    rhs: &str,
    on_fail: &str,
) {
    match (ty, val) {
        (Ty::Void, Val::Void) => {}
        (Ty::Int { .. } | Ty::Float { .. } | Ty::Ptr, _) => {
            writeln!(
                out,
                "{indent}if (!eq_bytes(&({lhs}), &({rhs}), sizeof({lhs}))) {{ {on_fail} }}"
            )
            .unwrap();
        }
        (Ty::Struct(fields), Val::Struct(vals)) => {
            for (i, (ft, fv)) in fields.iter().zip(vals).enumerate() {
                emit_leaf_cmp(
                    out,
                    indent,
                    ft,
                    fv,
                    &format!("{lhs}.f{i}"),
                    &format!("{rhs}.f{i}"),
                    on_fail,
                );
            }
        }
        (Ty::Union(fields), Val::Union { active, val }) => {
            emit_leaf_cmp(
                out,
                indent,
                &fields[*active],
                val,
                &format!("{lhs}.f{active}"),
                &format!("{rhs}.f{active}"),
                on_fail,
            );
        }
        (Ty::Array { elem, .. }, Val::Array(vals)) => {
            for (i, v) in vals.iter().enumerate() {
                emit_leaf_cmp(
                    out,
                    indent,
                    elem,
                    v,
                    &format!("{lhs}[{i}]"),
                    &format!("{rhs}[{i}]"),
                    on_fail,
                );
            }
        }
        _ => panic!("type/value mismatch in emit_leaf_cmp"),
    }
}

fn emit_ctype(out: &mut String, ty: &Ty, var: &str) {
    match ty {
        Ty::Void => writeln!(out, "    CType {var} = {{ .tag = CTYPE_VOID, .len = 0 }};").unwrap(),
        Ty::Int { bytes, .. } => {
            writeln!(out, "    CType {var} = {{ .tag = CTYPE_INT, .len = {bytes} }};").unwrap()
        }
        Ty::Float { bytes } => {
            writeln!(out, "    CType {var} = {{ .tag = CTYPE_FLOAT, .len = {bytes} }};").unwrap()
        }
        Ty::Ptr => writeln!(out, "    CType {var} = {{ .tag = CTYPE_INT, .len = 8 }};").unwrap(),
        Ty::Struct(fields) | Ty::Union(fields) => {
            let tag = if matches!(ty, Ty::Struct(_)) {
                "CTYPE_STRUCT"
            } else {
                "CTYPE_UNION"
            };
            let mut elems = Vec::with_capacity(fields.len());
            for (i, f) in fields.iter().enumerate() {
                let child = format!("{var}_{i}");
                emit_ctype(out, f, &child);
                elems.push(child);
            }
            writeln!(
                out,
                "    CType {var}_arr[{}] = {{ {} }};",
                fields.len(),
                elems.join(", ")
            )
            .unwrap();
            writeln!(
                out,
                "    CType {var} = {{ .tag = {tag}, .agg = {{ .ptr = {var}_arr, .len = {} }} }};",
                fields.len()
            )
            .unwrap();
        }
        Ty::Array { elem, len } => {
            let child = format!("{var}_e");
            emit_ctype(out, elem, &child);
            writeln!(
                out,
                "    CType {var} = {{ .tag = CTYPE_ARRAY, .agg = {{ .ptr = &{child}, .len = {len} }} }};"
            )
            .unwrap();
        }
    }
}

fn c_sig(tt: &TypeTable, case: &Case) -> String {
    let ret_ty = tt.c_type_only(&case.ret.0);
    let params = if case.args.is_empty() {
        "void".to_string()
    } else {
        case.args
            .iter()
            .enumerate()
            .map(|(i, (t, _))| tt.c_decl(t, &format!("p{i}")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("{ret_ty} case_{}({params})", case.id)
}

fn build_type_table(cases: &[Case]) -> TypeTable {
    let mut tt = TypeTable::new();
    for c in cases {
        for (t, _) in &c.args {
            tt.intern(t);
        }
        tt.intern(&c.ret.0);
    }
    tt
}

fn emit_guest_c(cases: &[Case], tt: &TypeTable) -> String {
    let mut s = String::from(
        "#include <stdint.h>\n\n\
        void *memcpy(void *dst, const void *src, unsigned long n) {\n\
            unsigned char *d = (unsigned char *)dst;\n\
            const unsigned char *s = (const unsigned char *)src;\n\
            for (unsigned long i = 0; i < n; ++i) d[i] = s[i];\n\
            return dst;\n\
        }\n\
        void *memset(void *dst, int c, unsigned long n) {\n\
            unsigned char *d = (unsigned char *)dst;\n\
            for (unsigned long i = 0; i < n; ++i) d[i] = (unsigned char)c;\n\
            return dst;\n\
        }\n\
        static inline int eq_bytes(const void *a, const void *b, unsigned long n) {\n\
            const unsigned char *pa = (const unsigned char *)a;\n\
            const unsigned char *pb = (const unsigned char *)b;\n\
            for (unsigned long i = 0; i < n; ++i) if (pa[i] != pb[i]) return 0;\n\
            return 1;\n\
        }\n\
        static inline float mk_f32(uint32_t u) { float f; __builtin_memcpy(&f, &u, 4); return f; }\n\
        static inline double mk_f64(uint64_t u) { double d; __builtin_memcpy(&d, &u, 8); return d; }\n\n\
        int g_bad_arg = -1;\n\n",
    );
    for def in &tt.defs {
        s.push_str(def);
    }
    s.push('\n');

    for c in cases {
        writeln!(s, "{} {{", c_sig(tt, c)).unwrap();
        writeln!(s, "    g_bad_arg = -1;").unwrap();
        for (i, (t, v)) in c.args.iter().enumerate() {
            let decl = tt.c_decl(t, &format!("exp_{i}"));
            let expr = c_val_expr(v, t);
            writeln!(s, "    {decl} = {expr};").unwrap();
            let on_fail = format!("g_bad_arg = {i}; goto done;");
            emit_leaf_cmp(&mut s, "    ", t, v, &format!("p{i}"), &format!("exp_{i}"), &on_fail);
        }
        writeln!(s, "done:;").unwrap();
        if !matches!(c.ret.0, Ty::Void) {
            let decl = tt.c_decl(&c.ret.0, "ret_v");
            let expr = c_val_expr(&c.ret.1, &c.ret.0);
            writeln!(s, "    {decl} = {expr};").unwrap();
            writeln!(s, "    return ret_v;").unwrap();
        }
        writeln!(s, "}}\n").unwrap();
    }
    s
}

fn emit_host_c(cases: &[Case], tt: &TypeTable) -> String {
    let mut s = String::from(
        "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n\n\
        enum { CTYPE_INT = 0, CTYPE_FLOAT = 1, CTYPE_VOID = 2, CTYPE_STRUCT = 3, CTYPE_ARRAY = 4, CTYPE_UNION = 5 };\n\
        typedef struct CType {\n\
            uint32_t tag;\n\
            union {\n\
                uintptr_t len;\n\
                struct { struct CType *ptr; uintptr_t len; } agg;\n\
            };\n\
        } CType;\n\
        typedef struct { CType *args; uint32_t args_len; CType ret; } CFunc;\n\n\
        int box64dl_init(void);\n\
        void *box64dl_dlopen(const char *path, int flags);\n\
        void *box64dl_sym(void *handle, const char *name);\n\
        int box64dl_close(void *handle);\n\
        int box64dl_call_runtime(void *func, CFunc args, void *args_val, void *ret_val);\n\
        const char *abi_plan_error(void);\n\n\
        static inline int eq_bytes(const void *a, const void *b, size_t n) {\n\
            return memcmp(a, b, n) == 0;\n\
        }\n\
        static inline float mk_f32(uint32_t u) { float f; memcpy(&f, &u, 4); return f; }\n\
        static inline double mk_f64(uint64_t u) { double d; memcpy(&d, &u, 8); return d; }\n\n",
    );
    for def in &tt.defs {
        s.push_str(def);
    }
    s.push('\n');

    for c in cases {
        writeln!(s, "static void run_{}(void *h, int *g_bad_arg) {{", c.id).unwrap();
        writeln!(s, "    fprintf(stderr, \"@{}\\n\", {});", "%d", c.id).unwrap();
        writeln!(s, "    void *fn = box64dl_sym(h, \"case_{}\");", c.id).unwrap();
        writeln!(
            s,
            "    if (!fn) {{ printf(\"FAIL {} PLAN -2 sym_null\\n\"); fflush(stdout); return; }}",
            c.id
        )
        .unwrap();

        for (i, (t, _)) in c.args.iter().enumerate() {
            emit_ctype(&mut s, t, &format!("ct_a{i}"));
        }
        emit_ctype(&mut s, &c.ret.0, "ct_ret");

        if c.args.is_empty() {
            writeln!(
                s,
                "    CFunc sig = {{ .args = NULL, .args_len = 0, .ret = ct_ret }};"
            )
            .unwrap();
            writeln!(s, "    void **arg_ptrs = NULL;").unwrap();
        } else {
            let ct_list: Vec<String> = (0..c.args.len()).map(|i| format!("ct_a{i}")).collect();
            writeln!(
                s,
                "    CType ct_args[{}] = {{ {} }};",
                c.args.len(),
                ct_list.join(", ")
            )
            .unwrap();
            writeln!(
                s,
                "    CFunc sig = {{ .args = ct_args, .args_len = {}, .ret = ct_ret }};",
                c.args.len()
            )
            .unwrap();
            for (i, (t, v)) in c.args.iter().enumerate() {
                let decl = tt.c_decl(t, &format!("val_{i}"));
                let expr = c_val_expr(v, t);
                writeln!(s, "    {decl} = {expr};").unwrap();
            }
            let ptrs: Vec<String> = (0..c.args.len()).map(|i| format!("&val_{i}")).collect();
            writeln!(
                s,
                "    void *arg_ptrs[{}] = {{ {} }};",
                c.args.len(),
                ptrs.join(", ")
            )
            .unwrap();
        }

        if matches!(c.ret.0, Ty::Void) {
            writeln!(s, "    void *ret_ptr = NULL;").unwrap();
        } else {
            let decl_got = tt.c_decl(&c.ret.0, "ret_got");
            let decl_exp = tt.c_decl(&c.ret.0, "ret_exp");
            let expr_exp = c_val_expr(&c.ret.1, &c.ret.0);
            writeln!(s, "    {decl_got};").unwrap();
            writeln!(s, "    memset(&ret_got, 0xAA, sizeof(ret_got));").unwrap();
            writeln!(s, "    {decl_exp} = {expr_exp};").unwrap();
            writeln!(s, "    void *ret_ptr = &ret_got;").unwrap();
        }

        writeln!(s, "    *g_bad_arg = -1;").unwrap();
        writeln!(
            s,
            "    int st = box64dl_call_runtime(fn, sig, arg_ptrs, ret_ptr);"
        )
        .unwrap();
        writeln!(
            s,
            "    if (st != 0) {{ printf(\"FAIL {} PLAN %d %s\\n\", st, abi_plan_error()); fflush(stdout); return; }}",
            c.id
        )
        .unwrap();
        writeln!(
            s,
            "    if (*g_bad_arg != -1) {{ printf(\"FAIL {} ARG %d\\n\", *g_bad_arg); fflush(stdout); return; }}",
            c.id
        )
        .unwrap();
        if !matches!(c.ret.0, Ty::Void) {
            let on_fail = format!("printf(\"FAIL {} RET\\n\"); fflush(stdout); return;", c.id);
            emit_leaf_cmp(&mut s, "    ", &c.ret.0, &c.ret.1, "ret_got", "ret_exp", &on_fail);
        }
        writeln!(s, "}}\n").unwrap();
    }

    writeln!(s, "int main(void) {{").unwrap();
    writeln!(s, "    if (box64dl_init() != 0) {{ fprintf(stderr, \"box64dl_init failed\\n\"); return 2; }}").unwrap();
    writeln!(s, "    void *h = box64dl_dlopen(\"./libguest.so\", 2);").unwrap();
    writeln!(s, "    if (!h) {{ fprintf(stderr, \"box64dl_dlopen failed\\n\"); return 3; }}").unwrap();
    writeln!(s, "    int *g_bad_arg = (int *)box64dl_sym(h, \"g_bad_arg\");").unwrap();
    writeln!(s, "    if (!g_bad_arg) {{ fprintf(stderr, \"g_bad_arg sym failed\\n\"); return 4; }}").unwrap();
    for c in cases {
        writeln!(s, "    run_{}(h, g_bad_arg);", c.id).unwrap();
    }
    writeln!(s, "    box64dl_close(h);").unwrap();
    writeln!(s, "    return 0;").unwrap();
    writeln!(s, "}}").unwrap();
    s
}

struct RunOut {
    fails: Vec<(usize, FailKind)>,
    crashed: Option<(usize, FailKind)>,
    stdout: String,
    stderr: String,
}

const GCC_FIXED: f64 = 0.05;
const GCC_PER_CASE: f64 = 0.011;
const CC_FIXED: f64 = 0.08;
const CC_PER_CASE: f64 = 0.017;
const RUN_FIXED: f64 = 0.01;
const RUN_PER_CASE: f64 = 0.0017;

struct ProgressState {
    completed: usize,
    failed: usize,
    active: usize,
    slot_est: Vec<f64>,
    slot_ran: Vec<usize>,
    last_draw: Instant,
}

struct SharedProgress {
    total: usize,
    jobs: usize,
    start: Instant,
    inner: Mutex<ProgressState>,
}

impl SharedProgress {
    fn new(total: usize, jobs: usize, start: Instant) -> Self {
        Self {
            total,
            jobs,
            start,
            inner: Mutex::new(ProgressState {
                completed: 0,
                failed: 0,
                active: jobs,
                slot_est: vec![0.0; jobs],
                slot_ran: vec![0; jobs],
                last_draw: start,
            }),
        }
    }

    fn draw_locked(&self, st: &ProgressState, phase: &str) {
        let est = st.completed as f64 + st.slot_est.iter().sum::<f64>();
        let frac = if self.total == 0 {
            1.0
        } else {
            (est / self.total as f64).clamp(0.0, 1.0)
        };
        let shown = (st.completed + st.slot_ran.iter().sum::<usize>()).min(self.total);
        let label = if self.jobs <= 1 {
            phase.to_string()
        } else {
            format!("{}w", st.active)
        };
        draw_progress(shown, self.total, frac, st.failed, &label, self.start);
    }

    fn update(&self, wid: usize, est_cases: f64, ran: usize, phase: &str) {
        let mut st = self.inner.lock().unwrap();
        st.slot_est[wid] = est_cases;
        st.slot_ran[wid] = ran;
        if st.last_draw.elapsed() >= Duration::from_millis(80) {
            st.last_draw = Instant::now();
            self.draw_locked(&st, phase);
        }
    }

    fn finish_sub_batch(&self, wid: usize, count: usize) {
        let mut st = self.inner.lock().unwrap();
        st.completed += count;
        st.slot_est[wid] = 0.0;
        st.slot_ran[wid] = 0;
        st.last_draw = Instant::now();
        let phase = if st.completed == self.total { "done" } else { "gcc" };
        self.draw_locked(&st, phase);
    }

    fn record_failure(&self, report: &str) {
        let mut st = self.inner.lock().unwrap();
        st.failed += 1;
        eprint!("\r\x1b[K{report}");
        st.last_draw = Instant::now();
        self.draw_locked(&st, "gcc");
    }

    fn worker_done(&self, wid: usize) {
        let mut st = self.inner.lock().unwrap();
        st.active -= 1;
        st.slot_est[wid] = 0.0;
        st.slot_ran[wid] = 0;
    }

    fn failed(&self) -> usize {
        self.inner.lock().unwrap().failed
    }
}

fn draw_progress(done: usize, total: usize, frac: f64, failed: usize, phase: &str, start: Instant) {
    const W: usize = 30;
    let frac = frac.clamp(0.0, 1.0);
    let filled = ((frac * W as f64).round() as usize).min(W);
    let bar = format!("{}{}", "=".repeat(filled), " ".repeat(W - filled));
    eprint!(
        "\r[{bar}] {:5.1}% {done}/{total} [{phase}] fail={failed} {:.1}s\x1b[K",
        frac * 100.0,
        start.elapsed().as_secs_f64()
    );
    io::stderr().flush().unwrap();
}

fn run_compiler(
    cmd: &mut Command,
    err_path: &Path,
    mut on_tick: Option<&mut dyn FnMut(f64)>,
) -> (ExitStatus, String) {
    let Some(tick) = on_tick.as_deref_mut() else {
        let out = cmd.output().expect("failed to spawn compiler");
        return (out.status, String::from_utf8_lossy(&out.stderr).into_owned());
    };
    let err_file = fs::File::create(err_path).unwrap();
    let mut child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::from(err_file))
        .spawn()
        .expect("failed to spawn compiler");
    let t0 = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let err = fs::read_to_string(err_path).unwrap_or_default();
            return (status, err);
        }
        tick(t0.elapsed().as_secs_f64());
        thread::sleep(Duration::from_millis(100));
    }
}

fn compile_and_run(
    dir: &Path,
    lib_dir: &Path,
    cases: &[Case],
    progress: Option<(&SharedProgress, usize)>,
) -> RunOut {
    fs::create_dir_all(dir).unwrap();
    let tt = build_type_table(cases);
    let guest_src = emit_guest_c(cases, &tt);
    let host_src = emit_host_c(cases, &tt);
    fs::write(dir.join("guest.c"), &guest_src).unwrap();
    fs::write(dir.join("host.c"), &host_src).unwrap();

    let n = cases.len() as f64;
    let t_gcc = GCC_FIXED + GCC_PER_CASE * n;
    let t_cc = CC_FIXED + CC_PER_CASE * n;
    let t_run = RUN_FIXED + RUN_PER_CASE * n;
    let t_all = t_gcc + t_cc + t_run;

    let mut g_cmd = Command::new("x86_64-linux-gnu-gcc");
    g_cmd
        .args(["-O0", "-shared", "-fPIC", "-nostdlib", "guest.c", "-o", "libguest.so"])
        .current_dir(dir);
    let mut g_tick = |dt: f64| {
        if let Some((sp, wid)) = progress {
            let u = (dt / t_gcc).min(0.99) * (t_gcc / t_all);
            sp.update(wid, n * u, 0, "gcc");
        }
    };
    let (g_status, g_err) = run_compiler(
        &mut g_cmd,
        &dir.join("_gcc.err"),
        progress.map(|_| &mut g_tick as &mut dyn FnMut(f64)),
    );
    if !g_status.success() {
        let msg = format!("guest.c compile failed:\n{g_err}");
        return RunOut {
            fails: vec![],
            crashed: Some((cases[0].id, FailKind::Compile(msg.clone()))),
            stdout: String::new(),
            stderr: msg,
        };
    }

    let lib_arg = lib_dir.to_string_lossy().into_owned();
    let rpath_arg = format!("-Wl,-rpath,{lib_arg}");
    let mut h_cmd = Command::new("cc");
    h_cmd
        .args(["-O0", "host.c", "-o", "host", "-L", &lib_arg, "-llibbox64dl", &rpath_arg])
        .current_dir(dir);
    let mut h_tick = |dt: f64| {
        if let Some((sp, wid)) = progress {
            let u = (t_gcc + (dt / t_cc).min(0.99) * t_cc) / t_all;
            sp.update(wid, n * u, 0, "cc ");
        }
    };
    let (h_status, h_err) = run_compiler(
        &mut h_cmd,
        &dir.join("_cc.err"),
        progress.map(|_| &mut h_tick as &mut dyn FnMut(f64)),
    );
    if !h_status.success() {
        let msg = format!("host.c compile failed:\n{h_err}");
        return RunOut {
            fails: vec![],
            crashed: Some((cases[0].id, FailKind::Compile(msg.clone()))),
            stdout: String::new(),
            stderr: msg,
        };
    }

    let (status, stdout, stderr) = if let Some((sp, wid)) = progress {
        sp.update(wid, n * ((t_gcc + t_cc) / t_all), 0, "run");
        let out_path = dir.join("_host.out");
        let out_file = fs::File::create(&out_path).unwrap();
        let mut child = Command::new("./host")
            .current_dir(dir)
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to run ./host");
        let mut stderr = String::new();
        let mut reader = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        let mut ran = 0usize;
        let mut last_draw = Instant::now();
        while reader.read_line(&mut line).unwrap() > 0 {
            if line.starts_with('@') {
                ran += 1;
                if last_draw.elapsed() >= Duration::from_millis(50) {
                    let u = (t_gcc + t_cc + (ran as f64 / n).min(1.0) * t_run) / t_all;
                    sp.update(wid, n * u, ran, "run");
                    last_draw = Instant::now();
                }
            }
            stderr.push_str(&line);
            line.clear();
        }
        let status = child.wait().unwrap();
        let stdout = fs::read_to_string(&out_path).unwrap_or_default();
        (status, stdout, stderr)
    } else {
        let out = Command::new("./host")
            .current_dir(dir)
            .output()
            .expect("failed to run ./host");
        (
            out.status,
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    let mut fails = Vec::new();
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("FAIL ") {
            let mut it = rest.splitn(3, ' ');
            let id: usize = it.next().unwrap().parse().unwrap();
            let tag = it.next().unwrap();
            let detail = it.next().unwrap_or("");
            let kind = match tag {
                "PLAN" => {
                    let mut dit = detail.splitn(2, ' ');
                    let st: i32 = dit.next().unwrap().parse().unwrap();
                    let msg = dit.next().unwrap_or("").to_string();
                    FailKind::Plan(st, msg)
                }
                "ARG" => FailKind::Arg(detail.parse().unwrap()),
                "RET" => FailKind::Ret,
                other => panic!("unknown FAIL tag: {other}"),
            };
            fails.push((id, kind));
        }
    }

    let crashed = if !status.success() {
        let last_id = stderr
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix('@').and_then(|s| s.parse::<usize>().ok()));
        let sig = status.signal();
        let code = status.code();
        let crash_id = last_id.unwrap_or_else(|| {
            panic!("host crashed before running any case: code={code:?} sig={sig:?}\nstdout:\n{stdout}\nstderr:\n{stderr}");
        });
        Some((crash_id, FailKind::Crash(code, sig)))
    } else {
        None
    };

    RunOut {
        fails,
        crashed,
        stdout,
        stderr,
    }
}

fn run_solo(dir: &Path, lib_dir: &Path, case: &Case) -> Option<(FailKind, String, String)> {
    let res = compile_and_run(dir, lib_dir, std::slice::from_ref(case), None);
    if let Some((_, kind)) = res.crashed {
        return Some((kind, res.stdout, res.stderr));
    }
    res.fails
        .into_iter()
        .next()
        .map(|(_, kind)| (kind, res.stdout, res.stderr))
}

fn shrink_node_cands(ty: &Ty, val: &Val) -> Vec<(Ty, Val)> {
    let mut out = Vec::new();
    match (ty, val) {
        (Ty::Int { bytes, signed }, Val::Int(v)) => {
            if *bytes > 1 {
                let nb = bytes / 2;
                let mask = (1u64 << (nb * 8)) - 1;
                out.push((Ty::Int { bytes: nb, signed: *signed }, Val::Int(v & mask)));
            }
            if *signed {
                out.push((Ty::Int { bytes: *bytes, signed: false }, Val::Int(*v)));
            }
        }
        (Ty::Ptr, _) => {
            out.push((Ty::Int { bytes: 8, signed: false }, Val::Int(0x1122_3344_5566_7788)));
        }
        (Ty::Struct(fields), Val::Struct(vals)) => {
            if fields.len() > 1 {
                for i in 0..fields.len() {
                    let mut nf = fields.clone();
                    let mut nv = vals.clone();
                    nf.remove(i);
                    nv.remove(i);
                    out.push((Ty::Struct(nf), Val::Struct(nv)));
                }
            }
            for i in 0..fields.len() {
                out.push((fields[i].clone(), vals[i].clone()));
            }
            out.push((Ty::Int { bytes: 8, signed: false }, Val::Int(0x1122_3344_5566_7788)));
            out.push((Ty::Float { bytes: 8 }, Val::F64(0x3ff4_0000_0000_0000)));
            for i in 0..fields.len() {
                for (st, sv) in shrink_node_cands(&fields[i], &vals[i]) {
                    let mut nf = fields.clone();
                    let mut nv = vals.clone();
                    nf[i] = st;
                    nv[i] = sv;
                    out.push((Ty::Struct(nf), Val::Struct(nv)));
                }
            }
        }
        (Ty::Union(fields), Val::Union { active, val }) => {
            if fields.len() > 1 {
                for i in 0..fields.len() {
                    if i == *active {
                        continue;
                    }
                    let mut nf = fields.clone();
                    nf.remove(i);
                    let na = if i < *active { active - 1 } else { *active };
                    out.push((Ty::Union(nf), Val::Union { active: na, val: val.clone() }));
                }
            }
            out.push((fields[*active].clone(), (**val).clone()));
            out.push((Ty::Int { bytes: 8, signed: false }, Val::Int(0x1122_3344_5566_7788)));
            out.push((Ty::Float { bytes: 8 }, Val::F64(0x3ff4_0000_0000_0000)));
            for (st, sv) in shrink_node_cands(&fields[*active], val) {
                let mut nf = fields.clone();
                nf[*active] = st;
                out.push((
                    Ty::Union(nf),
                    Val::Union {
                        active: *active,
                        val: Box::new(sv),
                    },
                ));
            }
        }
        (Ty::Array { elem, len }, Val::Array(vals)) => {
            if *len > 1 {
                let half = len / 2;
                out.push((
                    Ty::Array { elem: elem.clone(), len: half },
                    Val::Array(vals[..half].to_vec()),
                ));
                out.push((
                    Ty::Array { elem: elem.clone(), len: len - 1 },
                    Val::Array(vals[..len - 1].to_vec()),
                ));
            }
            out.push(((**elem).clone(), vals[0].clone()));
            for (st, sv) in shrink_node_cands(elem, &vals[0]) {
                let mut nvals = Vec::with_capacity(*len);
                nvals.push(sv);
                for v in &vals[1..] {
                    // keep compatible shape by reusing v if unchanged or replacing recursively
                    let cands = shrink_node_cands(elem, v);
                    if let Some((_, matched)) = cands.into_iter().find(|(ct, _)| ct == &st) {
                        nvals.push(matched);
                    } else {
                        nvals.push(v.clone());
                    }
                }
                if nvals.len() == *len {
                    out.push((
                        Ty::Array { elem: Box::new(st), len: *len },
                        Val::Array(nvals),
                    ));
                }
            }
        }
        _ => {}
    }
    out
}

fn shrink(
    dir: &Path,
    lib_dir: &Path,
    mut case: Case,
    mut kind: FailKind,
) -> (Case, FailKind, String, String) {
    let mut last_out = String::new();
    let mut last_err = String::new();

    for _ in 0..80 {
        let mut cands: Vec<Case> = Vec::new();

        if !matches!(case.ret.0, Ty::Void) && !matches!(kind, FailKind::Ret) {
            let mut c = case.clone();
            c.ret = (Ty::Void, Val::Void);
            cands.push(c);
        }

        if !case.args.is_empty() && !matches!(case.ret.0, Ty::Void) {
            let mut c = case.clone();
            c.args.clear();
            cands.push(c);
        }

        if case.args.len() >= 3 {
            let mid = case.args.len() / 2;
            let mut c1 = case.clone();
            c1.args = case.args[..mid].to_vec();
            cands.push(c1);
            let mut c2 = case.clone();
            c2.args = case.args[mid..].to_vec();
            cands.push(c2);
        }

        for i in 0..case.args.len() {
            let mut c = case.clone();
            c.args.remove(i);
            cands.push(c);
        }

        for i in 0..case.args.len() {
            for (nt, nv) in shrink_node_cands(&case.args[i].0, &case.args[i].1) {
                if !matches!(nt, Ty::Array { .. }) {
                    let mut c = case.clone();
                    c.args[i] = (nt, nv);
                    cands.push(c);
                }
            }
        }

        if !matches!(case.ret.0, Ty::Void) {
            for (nt, nv) in shrink_node_cands(&case.ret.0, &case.ret.1) {
                if !matches!(nt, Ty::Array { .. }) {
                    let mut c = case.clone();
                    c.ret = (nt, nv);
                    cands.push(c);
                }
            }
        }

        let mut accepted = false;
        for cand in cands {
            if let Some((k, out, err)) = run_solo(dir, lib_dir, &cand) {
                if kind.same_class(&k) {
                    case = cand;
                    kind = k;
                    last_out = out;
                    last_err = err;
                    accepted = true;
                    break;
                }
            }
        }
        if !accepted {
            break;
        }
    }

    (case, kind, last_out, last_err)
}

fn find_lib_dir(manifest_dir: &Path) -> PathBuf {
    if let Ok(v) = env::var("LIB_DIR") {
        let p = PathBuf::from(v);
        assert!(p.join("liblibbox64dl.so").exists(), "LIB_DIR missing liblibbox64dl.so: {}", p.display());
        return p;
    }
    let repo_root = manifest_dir.parent().unwrap();
    for sub in ["target/debug", "target/release"] {
        let p = repo_root.join(sub);
        if p.join("liblibbox64dl.so").exists() {
            return p;
        }
    }
    panic!("cannot find liblibbox64dl.so in target/debug or target/release; build libbox64dl first or set LIB_DIR");
}

fn report_failure(
    work_root: &Path,
    shrink_dir: &Path,
    lib_dir: &Path,
    case: Case,
    kind: FailKind,
    batch_out: &str,
    batch_err: &str,
) -> String {
    let fail_dir = work_root.join(format!("fail_{}", case.id));
    let mut report = String::new();

    let Some((solo_kind, solo_out, solo_err)) = run_solo(shrink_dir, lib_dir, &case) else {
        fs::create_dir_all(&fail_dir).unwrap();
        let tt = build_type_table(std::slice::from_ref(&case));
        fs::write(fail_dir.join("guest.c"), emit_guest_c(std::slice::from_ref(&case), &tt)).unwrap();
        fs::write(fail_dir.join("host.c"), emit_host_c(std::slice::from_ref(&case), &tt)).unwrap();
        writeln!(
            report,
            "\n=== FAIL case_{} (seed={:#x}) [BATCH-ONLY, passed solo] ===\nkind: {}\nrepro: {}\nbatch stdout:\n{}\nbatch stderr:\n{}",
            case.id,
            case.seed,
            kind,
            fail_dir.display(),
            batch_out.trim(),
            batch_err.trim(),
        )
        .unwrap();
        return report;
    };

    let (min_case, min_kind, min_out, min_err) = shrink(shrink_dir, lib_dir, case, solo_kind);
    let tt = build_type_table(std::slice::from_ref(&min_case));
    fs::create_dir_all(&fail_dir).unwrap();
    fs::write(fail_dir.join("guest.c"), emit_guest_c(std::slice::from_ref(&min_case), &tt)).unwrap();
    fs::write(fail_dir.join("host.c"), emit_host_c(std::slice::from_ref(&min_case), &tt)).unwrap();

    let sig = c_sig(&tt, &min_case);
    let defs = tt.defs.join("");
    let out_txt = if min_out.is_empty() { solo_out } else { min_out };
    let err_txt = if min_err.is_empty() { solo_err } else { min_err };

    writeln!(report, "\n=== FAIL case_{} (seed={:#x}) ===", min_case.id, min_case.seed).unwrap();
    writeln!(report, "error: {min_kind}").unwrap();
    writeln!(report, "signature: {sig}").unwrap();
    if !defs.is_empty() {
        write!(report, "typedefs:\n{defs}").unwrap();
    }
    if !out_txt.trim().is_empty() {
        writeln!(report, "stdout:\n{}", out_txt.trim()).unwrap();
    }
    if !err_txt.trim().is_empty() {
        writeln!(report, "stderr:\n{}", err_txt.trim()).unwrap();
    }
    writeln!(report, "repro: {}", fail_dir.display()).unwrap();
    report
}

fn print_help(prog: &str) {
    println!(
        "Usage: {prog} [SEED [BUDGET [BATCH_SIZE [JOBS]]]]\n\n\
         Args:\n\
         \x20 SEED        Base PRNG seed (u64, default: 1)\n\
         \x20 BUDGET      Total random cases to run (usize, default: 200)\n\
         \x20 BATCH_SIZE  Cases compiled and run per batch (usize, default: 50, min: 1)\n\
         \x20 JOBS        Parallel batch workers (usize, default: CPU count, min: 1)\n\n\
         Options:\n\
         \x20 -h, --help  Show this help message\n\n\
         Env:\n\
         \x20 LIB_DIR     Directory containing liblibbox64dl.so (default: target/debug or target/release)"
    );
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        print_help(&args[0]);
        return;
    }
    let base_seed: u64 = args.get(1).map(|s| s.parse().expect("invalid seed")).unwrap_or(1);
    let budget: usize = args.get(2).map(|s| s.parse().expect("invalid budget")).unwrap_or(200);
    let batch_size: usize = args
        .get(3)
        .map(|s| s.parse().expect("invalid batch_size"))
        .unwrap_or(50)
        .max(1);
    let default_jobs = thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let jobs: usize = args
        .get(4)
        .map(|s| s.parse().expect("invalid jobs"))
        .unwrap_or(default_jobs)
        .max(1);

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let lib_dir = find_lib_dir(&manifest_dir);
    let work_root = manifest_dir.join("target/work");
    let _ = fs::remove_dir_all(&work_root);
    fs::create_dir_all(&work_root).unwrap();

    let start = Instant::now();
    draw_progress(0, budget, 0.0, 0, "gen", start);
    let cases: Vec<Case> = (0..budget).map(|id| gen_case(base_seed, id)).collect();

    let num_batches = cases.len().div_ceil(batch_size);
    let workers = jobs.min(num_batches);
    let shared = SharedProgress::new(budget, workers, start);
    let next_batch = AtomicUsize::new(0);

    thread::scope(|s| {
        for wid in 0..workers {
            let cases = &cases;
            let work_root = &work_root;
            let lib_dir = &lib_dir;
            let shared = &shared;
            let next_batch = &next_batch;
            s.spawn(move || {
                let batch_dir = work_root.join(format!("_batch_{wid}"));
                let shrink_dir = work_root.join(format!("_shrink_{wid}"));
                loop {
                    let b = next_batch.fetch_add(1, Ordering::Relaxed);
                    let pos = b * batch_size;
                    if pos >= cases.len() {
                        break;
                    }
                    let end = (pos + batch_size).min(cases.len());
                    let mut sub_pos = pos;
                    while sub_pos < end {
                        let res = compile_and_run(&batch_dir, lib_dir, &cases[sub_pos..end], Some((shared, wid)));
                        for (fid, fkind) in res.fails {
                            let rep = report_failure(
                                work_root,
                                &shrink_dir,
                                lib_dir,
                                cases[fid].clone(),
                                fkind,
                                &res.stdout,
                                &res.stderr,
                            );
                            shared.record_failure(&rep);
                        }
                        let next_sub = if let Some((cid, ckind)) = res.crashed {
                            let rep = report_failure(
                                work_root,
                                &shrink_dir,
                                lib_dir,
                                cases[cid].clone(),
                                ckind,
                                &res.stdout,
                                &res.stderr,
                            );
                            shared.record_failure(&rep);
                            cid + 1
                        } else {
                            end
                        };
                        shared.finish_sub_batch(wid, next_sub - sub_pos);
                        sub_pos = next_sub;
                    }
                }
                shared.worker_done(wid);
            });
        }
    });

    let failed = shared.failed();
    draw_progress(budget, budget, 1.0, failed, "done", start);
    let passed = budget - failed;
    eprintln!("\nsummary: total={budget} passed={passed} failed={failed}");
}
