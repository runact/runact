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
use std::path::Path;
use std::sync::Arc;

const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

/// Wrapper around a dynamically loaded library with deterministic cleanup.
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
        let path_string = path.to_string_lossy();
        let c_path =
            CString::new(path_string.as_bytes()).map_err(|_| RuntimeError::RuntimeStopped)?;
        // SAFETY: `c_path` is a valid NUL-terminated path for the duration of
        // the call; the handle is owned by this struct and closed in `Drop`.
        let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            return Err(RuntimeError::RuntimeStopped);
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
            return Err(RuntimeError::RuntimeStopped);
        }
        Ok(unsafe { std::mem::transmute_copy(&ptr) })
    }

    /// Retrieve the vtable symbol exported by the dynamic library.
    pub fn get_vtable(&self) -> Result<ActorVTable, RuntimeError> {
        unsafe {
            let version_fn: extern "C" fn() -> *const i8 = self.symbol(b"runact_actor_version")?;
            let version_ptr = version_fn();
            if version_ptr.is_null() {
                return Err(RuntimeError::RuntimeStopped);
            }
            let version = CStr::from_ptr(version_ptr)
                .to_str()
                .map_err(|_| RuntimeError::RuntimeStopped)?
                .to_string();

            let type_name_fn: extern "C" fn() -> *const i8 =
                self.symbol(b"runact_actor_type_name")?;
            let type_name_ptr = type_name_fn();
            if type_name_ptr.is_null() {
                return Err(RuntimeError::RuntimeStopped);
            }
            let type_name = CStr::from_ptr(type_name_ptr)
                .to_str()
                .map_err(|_| RuntimeError::RuntimeStopped)?
                .to_string();

            let vtable_ptr_fn: extern "C" fn() -> *const u64 =
                self.symbol(b"runact_actor_vtable_ptr")?;
            let ptr = vtable_ptr_fn() as *const ActorVTable;
            if ptr.is_null() {
                return Err(RuntimeError::RuntimeStopped);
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
