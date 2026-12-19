//! Safe, worker-local handle to the pinned Tree-sitter grammars in native/.
use std::{ffi::c_void, io, ptr::NonNull};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub kind: u32,
    pub start: u32,
    pub end: u32,
    pub name_start: u32,
    pub name_end: u32,
}

unsafe extern "C" {
    fn spike_new() -> *mut c_void;
    fn spike_free(parser: *mut c_void);
    fn spike_parse(
        parser: *mut c_void,
        lang: u32,
        data: *const u8,
        len: u32,
        spans: *mut *const Span,
        count: *mut u32,
    ) -> i32;
}

pub struct Parser(NonNull<c_void>);

impl Parser {
    pub fn new() -> io::Result<Self> {
        // SAFETY: the C constructor takes no inputs and transfers ownership.
        NonNull::new(unsafe { spike_new() })
            .map(Self)
            .ok_or_else(|| io::Error::other("cannot allocate parser"))
    }

    pub fn parse(&mut self, lang: u32, data: &[u8]) -> io::Result<(&[Span], bool)> {
        let mut spans = std::ptr::null();
        let mut count = 0;
        let size = u32::try_from(data.len())
            .map_err(|_| io::Error::other("source exceeds Tree-sitter's byte range"))?;
        // SAFETY: all buffers live across this synchronous call. The native
        // parser retains only its own span array, never the source slice.
        let status = unsafe {
            spike_parse(
                self.0.as_ptr(),
                lang,
                data.as_ptr(),
                size,
                &mut spans,
                &mut count,
            )
        };
        if status < 0 {
            return Err(io::Error::other("Tree-sitter failed"));
        }
        // SAFETY: bridge.h promises count initialized, contiguous SpikeSpans
        // until the next parse or drop. The slice borrows self exclusively.
        let spans = if count == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(spans, count as usize) }
        };
        Ok((spans, status != 0))
    }
}
impl Drop for Parser {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner and the handle is still live.
        unsafe { spike_free(self.0.as_ptr()) }
    }
}
