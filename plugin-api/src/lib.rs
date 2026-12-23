//! C layout for plugin calls. The host and each DLL compile this crate
//! so the struct fields stay in the same order.

use std::ffi::{c_char, CStr, CString};

/// Bumped whenever a struct or function type in this crate changes shape.
///
/// The host refuses a DLL whose `ide_abi_version` differs. Without this
/// check a stale DLL left in `plugins/` is read with the wrong layout,
/// which is undefined behaviour rather than an error.
pub const ABI_VERSION: u32 = 1;

/// `ide_abi_version`: returns [`ABI_VERSION`] as compiled into the plugin.
pub type AbiVersionFn = unsafe extern "C" fn() -> u32;

/// Bits returned by `ide_capabilities`. The host only calls what a plugin claims.
pub mod caps {
    /// `ide_highlight` returns colors; the built-in highlighter can sit idle.
    pub const HIGHLIGHT: u32 = 1 << 0;
    /// `ide_check_syntax` returns diagnostics.
    pub const SYNTAX: u32 = 1 << 1;
    /// `ide_line_comment` is exported and answers.
    pub const LINE_COMMENT: u32 = 1 << 2;
}

/// `ide_capabilities`: a bit set from [`caps`].
pub type CapabilitiesFn = unsafe extern "C" fn() -> u32;

/// One range crossed into the host.
///
/// `repr(C)` is the C field order. A Rust `Vec` stays on its own side of
/// the DLL: each side has a separate allocator, so only raw pointers cross.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CSpan {
    pub start: u32,
    pub end: u32,
    pub kind: u32,
    pub message: *const c_char,
}

/// Pointer and length of a `CSpan` slice.
///
/// A null `spans` means this plugin did not handle the call. A non-null
/// pointer with `len == 0` means it handled the call and found nothing.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CSpanList {
    pub spans: *const CSpan,
    pub len: usize,
}

/// One span before it is turned into C pointers.
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub start: u32,
    pub end: u32,
    pub kind: u32,
    pub message: Option<String>,
}

/// Plugin-owned buffer. Returned pointers borrow this struct.
#[derive(Default)]
pub struct SpanBuf {
    spans: Vec<CSpan>,
    messages: Vec<CString>,
}

impl SpanBuf {
    /// Empty buffer. `const` so a plugin can put it in a `static Mutex`.
    pub const fn new_empty() -> Self {
        Self {
            spans: Vec::new(),
            messages: Vec::new(),
        }
    }

    /// Stores `rows` and returns pointers into `self`.
    ///
    /// `CString` owns each message. The host must copy the bytes before the
    /// next `store` call, because that call clears this buffer and reuses it.
    pub fn store(&mut self, rows: &[Outgoing]) -> CSpanList {
        self.messages.clear();
        self.spans.clear();
        if rows.is_empty() {
            return handled_empty();
        }
        for row in rows {
            if let Some(text) = &row.message {
                // NULs are stripped first, so `CString::new` cannot fail.
                let cleaned = text.replace('\0', "");
                self.messages
                    .push(CString::new(cleaned).unwrap_or_default());
            }
        }
        let mut message_index = 0;
        for row in rows {
            let message = if row.message.is_some() {
                let ptr = self.messages[message_index].as_ptr();
                message_index += 1;
                ptr
            } else {
                std::ptr::null()
            };
            self.spans.push(CSpan {
                start: row.start,
                end: row.end,
                kind: row.kind,
                message,
            });
        }
        CSpanList {
            spans: self.spans.as_ptr(),
            len: self.spans.len(),
        }
    }
}

/// Null message pointer stored in a static. A raw pointer is not `Sync`,
/// so this wrapper opts in. The pointer is null and `len` is 0.
struct SharedEmpty(CSpan);
// The pointer is null and never written, so sharing the static is sound.
unsafe impl Sync for SharedEmpty {}

/// This plugin handled the call and produced no spans.
pub fn handled_empty() -> CSpanList {
    static DUMMY: SharedEmpty = SharedEmpty(CSpan {
        start: 0,
        end: 0,
        kind: 0,
        message: std::ptr::null(),
    });
    CSpanList {
        spans: &DUMMY.0,
        len: 0,
    }
}

/// This plugin does not implement the call. The host should try another.
pub fn not_handled() -> CSpanList {
    CSpanList {
        spans: std::ptr::null(),
        len: 0,
    }
}

/// `extern "C"` function the host loads from every plugin.
///
/// The text pointer is only valid for this call. `path` is a NUL-terminated
/// UTF-8 path. The returned pointers live until the next call of this kind.
pub type CheckSyntaxFn = unsafe extern "C" fn(*const u8, usize, *const c_char) -> CSpanList;

/// Same shape as [`CheckSyntaxFn`], but `kind` is a color id and messages are null.
pub type HighlightFn = unsafe extern "C" fn(*const u8, usize, *const c_char) -> CSpanList;

/// Line-comment marker for one file. Both pointers are NUL-terminated UTF-8.
///
/// A null `prefix` means this plugin does not handle the path, and the host
/// should ask the next plugin. A non-null empty `prefix` means the file type
/// is known and has no comment: the host must not invent `//`. A null or
/// empty `suffix` means a prefix-only comment such as `//`. The host copies
/// the bytes before the next call.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CLineComment {
    pub prefix: *const c_char,
    pub suffix: *const c_char,
}

impl CLineComment {
    /// This plugin does not know how to comment the file.
    pub const fn not_handled() -> Self {
        Self {
            prefix: std::ptr::null(),
            suffix: std::ptr::null(),
        }
    }

    /// The extension is known and comments are not allowed. JSON uses this.
    ///
    /// `prefix` points at a static empty C string, which is different from a
    /// null pointer. Null means "try another plugin".
    pub const fn no_comment() -> Self {
        Self {
            prefix: c"".as_ptr(),
            suffix: std::ptr::null(),
        }
    }
}

/// `extern "C"` function a syntax plugin may export as `ide_line_comment`.
///
/// `path` is a NUL-terminated UTF-8 path. The returned pointers must stay
/// valid until the next call. A missing export is the same as [`CLineComment::not_handled`].
pub type LineCommentFn = unsafe extern "C" fn(*const c_char) -> CLineComment;

/// Converts a byte offset to the `u32` the ABI carries. Huge files saturate.
pub fn to_u32(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

/// Borrows the text the host passed in.
///
/// Invalid UTF-8 or a null pointer reads as `""`.
///
/// # Safety
/// `text` must be null or point at `len` readable bytes that stay valid for `'a`.
/// The host guarantees this for the duration of one call.
pub unsafe fn text_arg<'a>(text: *const u8, len: usize) -> &'a str {
    if text.is_null() || len == 0 {
        return "";
    }
    let bytes = std::slice::from_raw_parts(text, len);
    std::str::from_utf8(bytes).unwrap_or("")
}

/// Copies a NUL-terminated path from the host. Null reads as `""`.
///
/// # Safety
/// `path` must be null or a valid NUL-terminated string for the whole call.
pub unsafe fn path_arg(path: *const c_char) -> String {
    if path.is_null() {
        String::new()
    } else {
        CStr::from_ptr(path).to_string_lossy().into_owned()
    }
}

/// Runs `body` and turns a panic into `fallback`.
///
/// A panic must not unwind across `extern "C"`: that aborts the host. Every
/// exported function wraps its work in this.
pub fn guard<T>(fallback: T, body: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or(fallback)
}

/// Exports `ide_abi_version` and `ide_capabilities` from a plugin crate.
///
/// ```ignore
/// plugin_api::export_plugin_info!(plugin_api::caps::HIGHLIGHT);
/// ```
#[macro_export]
macro_rules! export_plugin_info {
    ($caps:expr) => {
        #[no_mangle]
        pub extern "C" fn ide_abi_version() -> u32 {
            $crate::ABI_VERSION
        }

        #[no_mangle]
        pub extern "C" fn ide_capabilities() -> u32 {
            $caps
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_keeps_the_message_alive() {
        let mut buf = SpanBuf::default();
        let list = buf.store(&[Outgoing {
            start: 1,
            end: 4,
            kind: 0,
            message: Some("broken".to_string()),
        }]);
        assert_eq!(list.len, 1);
        let span = unsafe { &*list.spans };
        let text = unsafe { std::ffi::CStr::from_ptr(span.message) };
        assert_eq!(text.to_str().unwrap(), "broken");
        assert_eq!(span.start, 1);
    }

    #[test]
    fn guard_turns_a_panic_into_the_fallback() {
        let value = guard(7, || -> i32 { panic!("boom") });
        assert_eq!(value, 7);
        assert_eq!(guard(7, || 1), 1);
    }

    #[test]
    fn raw_args_tolerate_null_and_bad_utf8() {
        assert_eq!(unsafe { text_arg(std::ptr::null(), 3) }, "");
        let bad = [0xff_u8, 0xfe];
        assert_eq!(unsafe { text_arg(bad.as_ptr(), bad.len()) }, "");
        assert_eq!(unsafe { path_arg(std::ptr::null()) }, "");
        assert_eq!(unsafe { path_arg(c"a.php".as_ptr()) }, "a.php");
        assert_eq!(to_u32(usize::MAX), u32::MAX);
    }
}

/// Feature modules in `modules/` (the database drivers, later others):
/// loaded when their feature is first used. One shape for all of them:
/// JSON in, JSON out, so a module and the editor share no Rust types.
///
/// Exports: `mod_abi_version`, `mod_start`, `mod_command`, `mod_request`,
/// `mod_poll`, `mod_free`, `mod_stop`. `mod_command`, `mod_request`,
/// `mod_poll` and `mod_free` may be called from several threads at once.
pub mod module {
    use std::ffi::{c_char, c_void};

    /// Bumped whenever a function below changes shape.
    pub const ABI_VERSION: u32 = 1;

    /// `mod_abi_version`: [`ABI_VERSION`] as compiled into the module.
    pub type AbiVersionFn = unsafe extern "C" fn() -> u32;

    /// Called from the module's threads when there are events to poll.
    pub type WakeFn = unsafe extern "C" fn(*mut c_void);

    /// `mod_start(config_json, wake, wake_data, error)`: a handle, or null
    /// with a message in `*error` (released with `mod_free`).
    pub type StartFn =
        unsafe extern "C" fn(*const c_char, WakeFn, *mut c_void, *mut *mut c_char) -> *mut c_void;

    /// `mod_command(handle, json)`: something to do, no answer.
    pub type CommandFn = unsafe extern "C" fn(*mut c_void, *const c_char);

    /// `mod_request(handle, json)`: a question answered at once, as JSON
    /// text released with `mod_free`.
    pub type RequestFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;

    /// `mod_poll(handle)`: a JSON array of events, or null when none.
    pub type PollFn = unsafe extern "C" fn(*mut c_void) -> *mut c_char;

    /// `mod_free(text)`: releases text the module returned.
    pub type FreeFn = unsafe extern "C" fn(*mut c_char);

    /// `mod_stop(handle)`: stops the module's threads and frees the handle.
    pub type StopFn = unsafe extern "C" fn(*mut c_void);
}
