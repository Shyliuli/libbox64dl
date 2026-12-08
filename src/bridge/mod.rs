use crate::bindings::*;
use crate::{NativeFunc, X64Func};
use core::ffi::c_char;
use anyhow::{Result,bail};
struct Bridge{
    b:*mut bridge_t
}
impl Bridge{
    pub fn new() -> Self {
        let bridge=unsafe{NewBridge()};
        Self{b:bridge}
    }
    pub fn ensure(&mut self,w:wrapper_t,f:NativeFunc,name:*const c_char)->Result<X64Func>{
        let ret =unsafe{AddCheckBridge(self.b,w,f.as_ptr(),0,name)};
        if ret != 0{
            Ok(X64Func::from_addr(ret))
        }
        else{
            bail!("AddCheckBridge failed!")
        }
    }
}

impl Drop for Bridge{
    fn drop(&mut self) {
        unsafe { FreeBridge(&mut self.b) }
    }
}