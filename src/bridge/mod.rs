pub mod ccodegen_wrapper;
mod jit;
mod lower;

use crate::NativeFunc;
use crate::bindings::*;
use crate::code_page::CodePages;
use abi_plan::CFunc;
use anyhow::{Context, Result, ensure};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    fn hasAlternate(addr: *mut c_void) -> i32;
}

struct Bridge {
    raw: *mut bridge_t,
    pages: CodePages,
}

unsafe impl Send for Bridge {}

impl Drop for Bridge {
    fn drop(&mut self) {
        unsafe { FreeBridge(&mut self.raw) }
    }
}

static BRIDGE: OnceLock<Mutex<Bridge>> = OnceLock::new();

pub(crate) fn init() {
    BRIDGE.get_or_init(|| {
        Mutex::new(Bridge {
            raw: unsafe { NewBridge() },
            pages: CodePages::default(),
        })
    });
}

pub(crate) enum Wrapper {
    Compiled(wrapper_t),
    Jit(CFunc),
}

pub(crate) fn register(func: NativeFunc, wrapper: Wrapper) -> Result<()> {
    ensure!(!func.is_null(), "null callback");
    ensure!(!matches!(wrapper, Wrapper::Compiled(None)), "null wrapper");
    let bridge = BRIDGE.get().context("box64dl not initialized")?;
    let mut bridge = bridge.lock().unwrap();
    if unsafe { hasAlternate(func.as_ptr()) } != 0 {
        return Ok(());
    }
    let entry = match wrapper {
        Wrapper::Compiled(entry) => entry,
        Wrapper::Jit(cfunc) => {
            let code = jit::gen_wrapper_code(cfunc)?;
            let addr = bridge.pages.emit(&code)?;
            let entry: unsafe extern "C" fn(*mut x64emu_t, usize) =
                unsafe { std::mem::transmute(addr) };
            Some(entry)
        }
    };
    let addr = unsafe { AddAutomaticBridge(bridge.raw, entry, func.as_ptr(), 0, std::ptr::null()) };
    ensure!(addr != 0, "AddAutomaticBridge failed");
    Ok(())
}
