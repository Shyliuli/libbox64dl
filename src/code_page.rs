use anyhow::{Result, ensure};
use cinline::c;

const CODE_PAGE_SIZE: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct CodePages {
    pages: Vec<CodePage>,
}

impl CodePages {
    pub(crate) fn emit(&mut self, code: &[u32]) -> Result<usize> {
        let bytes = std::mem::size_of_val(code);
        ensure!(bytes <= CODE_PAGE_SIZE, "code is too large: {bytes} bytes");
        if self
            .pages
            .last()
            .is_none_or(|page| page.used + bytes > CODE_PAGE_SIZE)
        {
            self.pages.push(CodePage::new()?);
        }
        let page = self.pages.last_mut().unwrap();
        unsafe {
            let ptr = page.ptr.add(page.used);
            std::ptr::copy_nonoverlapping(code.as_ptr().cast(), ptr, bytes);
            page.used += bytes;
            flush_icache(ptr, bytes);
            Ok(ptr as usize)
        }
    }
}

struct CodePage {
    ptr: *mut u8,
    used: usize,
}

unsafe impl Send for CodePage {}

impl Drop for CodePage {
    fn drop(&mut self) {
        let ptr = self.ptr;
        let cap = CODE_PAGE_SIZE;
        unsafe {
            c! {(ptr: *mut u8, cap: usize)
                munmap(ptr, cap);
            };
        }
    }
}

impl CodePage {
    fn new() -> Result<Self> {
        let cap = CODE_PAGE_SIZE;
        let ptr: *mut u8 = unsafe {
            c! {(cap: usize) -> *mut u8
                void *p = mmap(NULL, cap, PROT_READ | PROT_WRITE | PROT_EXEC,
                               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
                return p == MAP_FAILED ? NULL : p;
            }
        };
        ensure!(!ptr.is_null(), "failed to mmap {cap} bytes for code page");
        Ok(Self { ptr, used: 0 })
    }
}

fn flush_icache(start: *mut u8, len: usize) {
    unsafe {
        c! {(start: *mut u8, len: usize)
            __builtin___clear_cache(start, start + len);
        }
    }
}
