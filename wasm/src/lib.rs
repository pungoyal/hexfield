//! Minimal WebAssembly C-ABI bridge for [`hexfield::web::local::LocalSession`].
//!
//! Uses raw WASM linear memory with zero JS glue dependencies (`wasm-bindgen` not required):
//! JS allocates input bytes via `alloc`, calls `rpc(ptr, len)`, reads the UTF-8 JSON response
//! at `(out >> 32, out & 0xffffffff)`, and frees both buffers via `dealloc`.

use std::alloc::{Layout, alloc as rust_alloc, dealloc as rust_dealloc};
use std::cell::RefCell;

use hexfield::web::local::LocalSession;

thread_local! {
    static SESSION: RefCell<LocalSession> = RefCell::new(LocalSession::new());
}

/// Allocate `len` bytes of 1-byte-aligned memory inside the WASM linear heap.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    unsafe { rust_alloc(layout) }
}

/// Free a buffer previously returned by `alloc` or `rpc`.
///
/// # Safety
/// `ptr` and `len` must match an active allocation returned by `alloc` or `rpc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        unsafe { rust_dealloc(ptr, layout) };
    }
}

/// Dispatch one JSON RPC request and return a packed `(ptr << 32) | len` UTF-8 JSON response.
///
/// # Safety
/// `ptr..ptr+len` must point to valid UTF-8 bytes inside WASM memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rpc(ptr: *const u8, len: usize) -> u64 {
    let input = if ptr.is_null() || len == 0 {
        ""
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
        std::str::from_utf8(bytes).unwrap_or("")
    };
    let response = SESSION.with(|cell| cell.borrow_mut().dispatch(input));
    let out_bytes = response.as_bytes();
    let out_len = out_bytes.len();
    let out_ptr = alloc(out_len);
    if out_ptr.is_null() {
        return 0;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(out_bytes.as_ptr(), out_ptr, out_len);
    }
    ((out_ptr as u64) << 32) | (out_len as u64)
}
