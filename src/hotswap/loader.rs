//! Dynamic library loading without a third-party crate.
//!
//! `libloading` was a thin wrapper over the platform loader. This module calls
//! `dlopen`/`dlsym`/`dlclose` directly on Unix and keeps the same surface for
//! the hot-code-loading feature. It is `unsafe` at the FFI boundary; the rest
//! of Runact does not depend on it unless the feature is enabled.

use crate::error::RuntimeError;
use crate::hotswap::types::ActorVTable;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *mut c_char;
}

/// Describe the most recent dynamic-loader error.
fn last_error(context: &str) -> RuntimeError {
    // SAFETY: `dlerror` returns either null or a NUL-terminated string owned
    // by the loader until the next call.
    unsafe {
        let ptr = dlerror();
        if ptr.is_null() {
            RuntimeError::DynamicLoad(context.to_string())
        } else {
            let message = CStr::from_ptr(ptr).to_string_lossy().into_owned();
            RuntimeError::DynamicLoad(format!("{context}: {message}"))
        }
    }
}

/// Wrapper around a dynamically loaded library with deterministic cleanup.
///
/// # Safety invariant
///
/// The library must outlive every [`ActorVTable`] obtained from it. The
/// `vtable` fields are raw function pointers into the library; `dlclose` in
/// `Drop` invalidates them. `CodeManager` owns the libraries, so it must not be
/// dropped while any actor can still dispatch through a vtable. In particular,
/// `Runtime::shutdown` waits for actors only up to `shutdown_timeout`; a
/// wedged actor that outlives that deadline can race with unload.
pub struct DynamicLibrary {
    handle: *mut c_void,
    #[allow(dead_code)]
    path: std::path::PathBuf,
}

// The handle is only used for `dlsym`/`dlclose`, both of which are thread-safe
// for a library that remains loaded. Access is immutable after `load`.
unsafe impl Send for DynamicLibrary {}
unsafe impl Sync for DynamicLibrary {}

impl DynamicLibrary {
    /// Load a shared library.
    pub fn load(path: &Path) -> Result<Self, RuntimeError> {
        // Use the raw OS bytes: `to_string_lossy` can silently point at a
        // different file for a non-UTF-8 path.
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| RuntimeError::DynamicLoad("path contains NUL".to_string()))?;
        // SAFETY: `c_path` is a valid NUL-terminated path for the duration of
        // the call; the handle is owned by this struct and closed in `Drop`.
        let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            return Err(last_error(&format!("dlopen({})", path.display())));
        }
        Ok(Self {
            handle,
            path: path.to_path_buf(),
        })
    }

    /// Resolve a symbol. `T` must be a function pointer or another pointer-sized
    /// plain-old-data type.
    ///
    /// # Safety
    ///
    /// The caller must know the symbol's real signature; resolving an
    /// incompatible symbol and calling it is undefined behavior.
    unsafe fn symbol<T: Copy>(&self, name: &[u8]) -> Result<T, RuntimeError> {
        let c_name = CString::new(name).map_err(|_| RuntimeError::RuntimeStopped)?;
        let ptr = unsafe { dlsym(self.handle, c_name.as_ptr()) };
        if ptr.is_null() {
            return Err(last_error(&format!(
                "dlsym({})",
                String::from_utf8_lossy(name)
            )));
        }
        Ok(unsafe { std::mem::transmute_copy(&ptr) })
    }

    /// Retrieve the vtable symbol exported by the dynamic library.
    pub fn get_vtable(&self) -> Result<ActorVTable, RuntimeError> {
        unsafe {
            let version_fn: extern "C" fn() -> *const i8 = self.symbol(b"runact_actor_version")?;
            let version_ptr = version_fn();
            if version_ptr.is_null() {
                return Err(RuntimeError::DynamicLoad(
                    "runact_actor_version returned null".to_string(),
                ));
            }
            let version = CStr::from_ptr(version_ptr)
                .to_str()
                .map_err(|_| {
                    RuntimeError::DynamicLoad("runact_actor_version is not valid UTF-8".to_string())
                })?
                .to_string();

            let type_name_fn: extern "C" fn() -> *const i8 =
                self.symbol(b"runact_actor_type_name")?;
            let type_name_ptr = type_name_fn();
            if type_name_ptr.is_null() {
                return Err(RuntimeError::DynamicLoad(
                    "runact_actor_type_name returned null".to_string(),
                ));
            }
            let type_name = CStr::from_ptr(type_name_ptr)
                .to_str()
                .map_err(|_| {
                    RuntimeError::DynamicLoad(
                        "runact_actor_type_name is not valid UTF-8".to_string(),
                    )
                })?
                .to_string();

            let vtable_ptr_fn: extern "C" fn() -> *const u64 =
                self.symbol(b"runact_actor_vtable_ptr")?;
            let ptr = vtable_ptr_fn() as *const ActorVTable;
            if ptr.is_null() {
                return Err(RuntimeError::DynamicLoad(
                    "runact_actor_vtable_ptr returned null".to_string(),
                ));
            }
            let vtable = ptr.read();

            Ok(ActorVTable {
                version,
                type_name,
                handle_message_fn: vtable.handle_message_fn,
                serialize_fn: vtable.serialize_fn,
                deserialize_fn: vtable.deserialize_fn,
                migrate_fn: vtable.migrate_fn,
                drop_fn: vtable.drop_fn,
            })
        }
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        // SAFETY: `handle` came from `dlopen` and is closed exactly once here.
        unsafe {
            dlclose(self.handle);
        }
    }
}

/// Loader for dynamic libraries with error handling.
pub struct LibraryLoader;

impl LibraryLoader {
    pub fn load(path: &Path) -> Result<Arc<DynamicLibrary>, RuntimeError> {
        let lib = DynamicLibrary::load(path)?;
        Ok(Arc::new(lib))
    }
}
