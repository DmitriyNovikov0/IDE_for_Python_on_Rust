//! Feature modules: DLLs in `modules/` loaded when their feature is first
//! used, so the program stays small (see `plugin_api::module`). Commands,
//! questions and events cross as JSON text.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};

use libloading::Library;
use plugin_api::module::{
    AbiVersionFn, CommandFn, FreeFn, PollFn, RequestFn, StartFn, StopFn, WakeFn, ABI_VERSION,
};
use serde_json::Value;

use crate::Waker;

/// A started module. Dropping it stops the module's threads.
///
/// `command` and `poll` (one-way commands and streamed events) are not
/// used by the database module, the only one so far; they stay for modules
/// that stream, such as plugins for web frameworks.
#[allow(dead_code)]
pub struct Module {
    handle: *mut c_void,
    command: CommandFn,
    request: RequestFn,
    poll: PollFn,
    free: FreeFn,
    stop: StopFn,
    /// The wake-up the module calls; freed after the handle.
    wake: *mut Waker,
    /// Keeps the DLL mapped while the pointers above are used.
    _library: Library,
}

impl Module {
    /// Loads `modules/<name>` and starts it with `config`.
    pub fn start(name: &str, config: &Value, wake: Waker) -> Result<Self, String> {
        let path = module_path(name)
            .ok_or_else(|| format!("Нет модуля modules/{name}: пересоберите IDE (deploy.bat)."))?;
        // SAFETY: the module comes from the editor's own `modules` folder;
        // each symbol is read with the type `plugin-api` declares, after
        // the version check.
        unsafe {
            let library =
                Library::new(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            let version = library
                .get::<AbiVersionFn>(b"mod_abi_version\0")
                .map(|symbol| symbol())
                .map_err(|_| format!("Модуль {name} устарел: пересоберите IDE."))?;
            if version != ABI_VERSION {
                return Err(format!(
                    "Модуль {name} версии {version}, нужна {ABI_VERSION}: пересоберите IDE."
                ));
            }
            let missing = |error: libloading::Error| format!("Модуль {name} повреждён: {error}");
            let start = *library.get::<StartFn>(b"mod_start\0").map_err(missing)?;
            let command = *library
                .get::<CommandFn>(b"mod_command\0")
                .map_err(missing)?;
            let request = *library
                .get::<RequestFn>(b"mod_request\0")
                .map_err(missing)?;
            let poll = *library.get::<PollFn>(b"mod_poll\0").map_err(missing)?;
            let free = *library.get::<FreeFn>(b"mod_free\0").map_err(missing)?;
            let stop = *library.get::<StopFn>(b"mod_stop\0").map_err(missing)?;
            let config = CString::new(config.to_string()).unwrap_or_default();
            let wake = Box::into_raw(Box::new(wake));
            let mut error: *mut c_char = std::ptr::null_mut();
            let handle = start(config.as_ptr(), call_wake, wake.cast(), &mut error);
            if handle.is_null() {
                drop(Box::from_raw(wake));
                let message = if error.is_null() {
                    format!("Модуль {name} не запустился.")
                } else {
                    let text = CStr::from_ptr(error).to_string_lossy().into_owned();
                    free(error);
                    text
                };
                return Err(message);
            }
            Ok(Self {
                handle,
                command,
                request,
                poll,
                free,
                stop,
                wake,
                _library: library,
            })
        }
    }

    #[allow(dead_code)]
    pub fn command(&self, command: &Value) {
        let Ok(text) = CString::new(command.to_string()) else {
            return;
        };
        // SAFETY: `handle` is live until drop; the text is NUL-terminated.
        unsafe { (self.command)(self.handle, text.as_ptr()) };
    }

    /// Asks and waits for the answer (`Null` when there is none).
    pub fn request(&self, request: &Value) -> Value {
        let Ok(text) = CString::new(request.to_string()) else {
            return Value::Null;
        };
        // SAFETY: as in `command`; the answer goes back through `free`.
        let answer = unsafe {
            let raw = (self.request)(self.handle, text.as_ptr());
            if raw.is_null() {
                return Value::Null;
            }
            let answer = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (self.free)(raw);
            answer
        };
        serde_json::from_str(&answer).unwrap_or(Value::Null)
    }

    #[allow(dead_code)]
    pub fn poll(&self) -> Vec<Value> {
        // SAFETY: as in `request`.
        let text = unsafe {
            let raw = (self.poll)(self.handle);
            if raw.is_null() {
                return Vec::new();
            }
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (self.free)(raw);
            text
        };
        serde_json::from_str(&text).unwrap_or_default()
    }
}

// SAFETY: modules must accept calls from any thread (see
// `plugin_api::module`); the pointers are only passed back to them.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: the module stops calling `call_wake` before `stop`
        // returns, so the waker can go after it.
        unsafe {
            (self.stop)(self.handle);
            drop(Box::from_raw(self.wake));
        }
    }
}

unsafe extern "C" fn call_wake(data: *mut c_void) {
    if let Some(wake) = data.cast::<Waker>().as_ref() {
        wake();
    }
}

// The compiler cannot check this signature against the module's, so it
// is pinned here to the type both sides share.
const _: WakeFn = call_wake;

/// `modules/<name>` next to the program or the project: the first folder
/// up from the working directory or the exe that has it. A copy outside
/// `target/` wins, as with plugins.
pub fn module_path(name: &str) -> Option<PathBuf> {
    let file = format!(
        "{}{name}.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );
    let starts = [
        std::env::current_dir().ok(),
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
    ];
    let mut under_target = None;
    for start in starts.into_iter().flatten() {
        for dir in start.ancestors() {
            let candidate = dir.join("modules").join(&file);
            if !candidate.is_file() {
                continue;
            }
            if !candidate
                .components()
                .any(|part| part.as_os_str() == "target")
            {
                return Some(candidate);
            }
            under_target.get_or_insert(candidate);
        }
    }
    under_target
}
