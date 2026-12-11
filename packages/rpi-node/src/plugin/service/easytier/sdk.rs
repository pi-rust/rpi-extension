//! Minimal binding to the EasyTier SDK's in-process lifecycle API.
use libloading::Library as DynamicLibrary;
use std::{
    ffi::{c_char, c_int, CStr},
    path::Path,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Once,
    },
};

type Start = unsafe extern "C" fn(*const c_char) -> c_int;
type Retain = unsafe extern "C" fn(*const *const c_char, usize) -> c_int;

type Credentials = unsafe extern "C" fn(*const c_char, *mut u8, usize) -> isize;

// EasyTier shares its instance registry across all callers of the same library.
// This adapter owns at most one instance in the dedicated rpi supervisor.
static INSTANCE: AtomicBool = AtomicBool::new(false);

pub(super) struct Library {
    _handle: DynamicLibrary,
    start: Start,
    retain: Retain,
    pin: Once,
    credentials: Option<Credentials>,
}

impl Library {
    pub(super) fn open(path: &Path) -> Result<Arc<Self>, String> {
        // SAFETY: The path refers to the bundled library or a locally configured
        // replacement. Its ABI is pinned to the upstream easytier-ffi exports.
        unsafe {
            let handle = DynamicLibrary::new(path)
                .map_err(|error| format!("Cannot load the EasyTier SDK: {error}"))?;
            let start = *handle
                .get::<Start>(b"run_network_instance\0")
                .map_err(|_| "EasyTier SDK is missing run_network_instance")?;
            let retain = *handle
                .get::<Retain>(b"retain_network_instance\0")
                .map_err(|_| "EasyTier SDK is missing retain_network_instance")?;
            let credentials = handle
                .get::<Credentials>(b"workrpi_easytier_credentials\0")
                .ok()
                .map(|symbol| *symbol);
            Ok(Arc::new(Self {
                _handle: handle,
                start,
                retain,
                pin: Once::new(),
                credentials,
            }))
        }
    }

    pub(super) fn supports_credentials(&self) -> bool {
        self.credentials.is_some()
    }

    pub(super) fn credentials(&self, request: &CStr) -> Result<serde_json::Value, &'static str> {
        let credentials = self
            .credentials
            .ok_or("EasyTier SDK does not support device credentials")?;
        let mut response = [0; 8192];
        // SAFETY: Both pointers refer to live buffers for this synchronous call.
        let length =
            unsafe { credentials(request.as_ptr(), response.as_mut_ptr(), response.len()) };
        let bytes = usize::try_from(length)
            .ok()
            .and_then(|length| response.get(..length))
            .ok_or("EasyTier credential request failed")?;
        serde_json::from_slice(bytes).map_err(|_| "Invalid EasyTier response")
    }

    pub(super) fn start(self: &Arc<Self>, config: &CStr) -> Result<Instance, &'static str> {
        INSTANCE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "An EasyTier instance is already owned by rpi-node")?;
        // EasyTier joins its launcher, but the launcher's shutdown_background()
        // can leave blocking tasks (such as DNS) executing in this library.
        // Keep one reference mapped for the process lifetime, even if start fails.
        self.pin.call_once(|| std::mem::forget(Arc::clone(self)));
        // SAFETY: `config` is a NUL-terminated buffer valid for the call. The SDK copies it.
        if unsafe { (self.start)(config.as_ptr()) } != 0 {
            INSTANCE.store(false, Ordering::Release);
            return Err("The EasyTier SDK rejected the network configuration");
        }
        Ok(Instance {
            library: self.clone(),
        })
    }
}

pub(super) struct Instance {
    library: Arc<Library>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: The SDK accepts a null pointer for zero retained instances.
        // It drops the instance and joins its launcher thread.
        if unsafe { (self.library.retain)(ptr::null(), 0) } != 0 {
            // Retain ownership if the SDK could not stop its instance.
            eprintln!("rpi-node could not stop its EasyTier SDK instance");
        } else {
            INSTANCE.store(false, Ordering::Release);
        }
    }
}
