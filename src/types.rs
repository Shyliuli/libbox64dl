use core::ffi::c_void;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct NativeFunc(pub *mut c_void);

unsafe impl Send for NativeFunc {}
unsafe impl Sync for NativeFunc {}

impl NativeFunc {
    pub fn from_ptr(ptr: *mut c_void) -> Self { Self(ptr) }
    pub fn from_addr(addr: usize) -> Self { Self(addr as *mut c_void) }
    pub fn as_ptr(self) -> *mut c_void { self.0 }
    pub fn as_addr(self) -> usize { self.0 as usize }
    pub fn is_null(self) -> bool { self.0.is_null() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct X64Func(pub *mut c_void);

unsafe impl Send for X64Func {}
unsafe impl Sync for X64Func {}

impl X64Func {
    pub fn from_ptr(ptr: *mut c_void) -> Self { Self(ptr) }
    pub fn from_addr(addr: usize) -> Self { Self(addr as *mut c_void) }
    pub fn as_ptr(self) -> *mut c_void { self.0 }
    pub fn as_addr(self) -> usize { self.0 as usize }
    pub fn is_null(self) -> bool { self.0.is_null() }
}
