#![allow(unsafe_code)]

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::c_void,
    ptr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

const CALLBACKS_VERSION: i32 = 4;
#[cfg(feature = "virgl-cgl")]
const CAPSET_VIRGL: u32 = 1;
const CAPSET_VIRGL2: u32 = 2;
const CAPSET_VENUS: u32 = 4;
const CAPSET_NEPTUNE: u32 = 7;
const VIRGL_RENDERER_THREAD_SYNC: i32 = 1 << 1;
const VIRGL_RENDERER_USE_SURFACELESS: i32 = 1 << 3;
const VIRGL_RENDERER_USE_GLES: i32 = 1 << 4;
const VIRGL_RENDERER_USE_EXTERNAL_BLOB: i32 = 1 << 5;
const VIRGL_RENDERER_VENUS: i32 = 1 << 6;
const VIRGL_RENDERER_NO_VIRGL: i32 = 1 << 7;
const VIRGL_RENDERER_ASYNC_FENCE_CB: i32 = 1 << 8;
const VIRGL_RENDERER_RENDER_SERVER: i32 = 1 << 9;
const VIRGL_RENDERER_NATIVE_SHARE_TEXTURE: i32 = 1 << 12;
const VIRGL_RENDERER_NEPTUNE: i32 = 1 << 15;
const MAX_CAPSET_BYTES: u32 = 64 * 1024;
const VIRGL_RENDERER_FENCE_FLAGS_ORDERED: u32 = 0;
const NATIVE_HANDLE_METAL_TEXTURE: i32 = 2;

pub(crate) fn trace_context_fence(
    event: &str,
    context_id: u32,
    ring_index: u32,
    fence_id: u64,
    detail: usize,
) {
    static TRACE: OnceLock<bool> = OnceLock::new();
    if event == "response" {
        crate::frame_timeline::signal(context_id, ring_index, fence_id);
    }
    if !*TRACE.get_or_init(|| crate::trace_switch("PORTWYN_FENCE_TRACE")) {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    eprintln!(
        "PORTWYN_FENCE_TRACE time_ns={now} event={event} context={context_id} ring={ring_index} fence={fence_id} detail={detail}"
    );
}

#[repr(C)]
struct RendererCallbacks {
    version: i32,
    write_fence: Option<extern "C" fn(*mut c_void, u32)>,
    // The Apple OpenGL build installs its own GL callbacks.
    create_gl_context: *const c_void,
    destroy_gl_context: *const c_void,
    make_current: *const c_void,
    get_drm_fd: Option<extern "C" fn(*mut c_void) -> i32>,
    write_context_fence: Option<extern "C" fn(*mut c_void, u32, u32, u64)>,
    get_server_fd: Option<extern "C" fn(*mut c_void, u32) -> i32>,
    get_egl_display: *const c_void,
}

#[repr(C)]
struct RendererIovec {
    base: *mut c_void,
    length: usize,
}

// SAFETY: The addresses are guest memory, which any thread may use.
unsafe impl Send for RendererIovec {}

#[repr(C)]
struct RendererBlobArgs {
    resource_id: u32,
    context_id: u32,
    blob_memory: u32,
    blob_flags: u32,
    blob_id: u64,
    size: u64,
    iovecs: *const RendererIovec,
    iovec_count: u32,
}

#[repr(C)]
struct RendererResourceCreateArgs {
    handle: u32,
    target: u32,
    format: u32,
    bind: u32,
    width: u32,
    height: u32,
    depth: u32,
    array_size: u32,
    last_level: u32,
    samples: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RendererResourceInfo {
    handle: u32,
    virgl_format: u32,
    width: u32,
    height: u32,
    depth: u32,
    flags: u32,
    texture_id: u32,
    stride: u32,
    drm_fourcc: i32,
    fd: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union RendererNativeHandle {
    d3d_texture: *mut c_void,
    native_handle: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RendererResourceInfoExt {
    version: i32,
    base: RendererResourceInfo,
    has_dmabuf_export: bool,
    planes: i32,
    modifiers: u64,
    handle: RendererNativeHandle,
    native_type: i32,
}

const RESOURCE_INFO_EXT_VERSION: i32 = 1;

#[repr(C)]
struct RendererBox {
    x: u32,
    y: u32,
    z: u32,
    width: u32,
    height: u32,
    depth: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererResource3d {
    pub(crate) target: u32,
    pub(crate) format: u32,
    pub(crate) bind: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u32,
    pub(crate) array_size: u32,
    pub(crate) last_level: u32,
    pub(crate) samples: u32,
    pub(crate) flags: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererTransfer3d {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) z: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u32,
    pub(crate) level: u32,
    pub(crate) stride: u32,
    pub(crate) layer_stride: u32,
    pub(crate) offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RendererFenceTarget {
    Legacy {
        fence_id: u32,
    },
    Context {
        context_id: u32,
        ring_index: u32,
        fence_id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RendererFence {
    target: RendererFenceTarget,
    submitted_at: Instant,
}

impl RendererFence {
    pub(crate) fn trace_wait(self, kind: &str) {
        let elapsed = self.waiting_for(Instant::now());
        match self.target {
            RendererFenceTarget::Legacy { fence_id } => {
                crate::profiling::slow_wait(format_args!("{kind} legacy={fence_id}"), elapsed);
            }
            RendererFenceTarget::Context {
                context_id,
                ring_index,
                fence_id,
            } => crate::profiling::slow_wait(
                format_args!("{kind} context={context_id} ring={ring_index} fence={fence_id}"),
                elapsed,
            ),
        }
    }

    pub(crate) fn waiting_for(self, now: Instant) -> Duration {
        now.saturating_duration_since(self.submitted_at)
    }
}

#[cfg(test)]
impl RendererFence {
    pub(crate) fn test_context(context_id: u32, ring_index: u32, fence_id: u64) -> Self {
        Self {
            target: RendererFenceTarget::Context {
                context_id,
                ring_index,
                fence_id,
            },
            submitted_at: Instant::now(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RendererFenceStatus {
    Pending,
    Complete,
}

#[derive(Default)]
struct CallbackState {
    legacy_fences: Mutex<Vec<u32>>,
    context_fences: Mutex<ContextFenceState>,
    completion_wakeup: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl CallbackState {
    fn poll_fence(&self, fence: RendererFence) -> Result<RendererFenceStatus> {
        let complete = match fence.target {
            RendererFenceTarget::Legacy { fence_id } => {
                remove_legacy_fence(&self.legacy_fences, fence_id)?
            }
            RendererFenceTarget::Context {
                context_id,
                ring_index,
                fence_id,
            } => take_context_fence_completion(
                &self.context_fences,
                (context_id, ring_index, fence_id),
            )?,
        };
        // Cold pipeline compilation has no completion deadline. Elapsed time
        // is diagnostic; only a real callback retires work.
        Ok(if complete {
            RendererFenceStatus::Complete
        } else {
            RendererFenceStatus::Pending
        })
    }

    fn wake_coordinator(&self) {
        if let Ok(wakeup) = self.completion_wakeup.lock()
            && let Some(wakeup) = wakeup.as_ref()
        {
            wakeup();
        }
    }
}

#[derive(Default)]
struct ContextFenceState {
    /// Fences are ordered by renderer submission, not by their guest-provided
    /// numeric IDs. A merged callback for a later fence retires every earlier
    /// fence on the same context ring, but must never retire a lower-ID fence
    /// that the guest submits afterwards.
    pending: BTreeMap<(u32, u32), VecDeque<u64>>,
    completed: BTreeSet<(u32, u32, u64)>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GuestIovec {
    pub(crate) host_address: usize,
    pub(crate) length: usize,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RendererMapping {
    pub(crate) host_address: usize,
    pub(crate) length: u64,
    pub(crate) map_info: u32,
}

pub(crate) struct MetalScanoutHandle {
    handle: *mut c_void,
}

impl MetalScanoutHandle {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.handle
    }
}

unsafe extern "C" {
    fn virgl_renderer_init(
        cookie: *mut c_void,
        flags: i32,
        callbacks: *const RendererCallbacks,
    ) -> i32;
    fn virgl_renderer_cleanup(cookie: *mut c_void);
    fn virgl_renderer_get_cap_set(capset: u32, version: *mut u32, size: *mut u32);
    fn virgl_renderer_fill_caps(capset: u32, version: u32, caps: *mut c_void);
    fn virgl_renderer_context_create_with_flags(
        context_id: u32,
        context_flags: u32,
        name_length: u32,
        name: *const i8,
    ) -> i32;
    fn virgl_renderer_context_destroy(context_id: u32);
    fn virgl_renderer_submit_cmd(buffer: *mut c_void, context_id: i32, dwords: i32) -> i32;
    fn virgl_renderer_ctx_attach_resource(context_id: i32, resource_id: i32);
    fn virgl_renderer_ctx_detach_resource(context_id: i32, resource_id: i32);
    fn virgl_renderer_resource_create(
        args: *mut RendererResourceCreateArgs,
        iovecs: *mut RendererIovec,
        iovec_count: u32,
    ) -> i32;
    fn virgl_renderer_resource_get_info_ext(
        resource_id: i32,
        info: *mut RendererResourceInfoExt,
    ) -> i32;

    fn virgl_renderer_resource_create_blob(args: *const RendererBlobArgs) -> i32;
    fn virgl_renderer_resource_unref(resource_id: u32);
    fn virgl_renderer_resource_attach_iov(
        resource_id: i32,
        iovecs: *mut RendererIovec,
        iovec_count: i32,
    ) -> i32;
    fn virgl_renderer_resource_detach_iov(
        resource_id: i32,
        iovecs: *mut *mut RendererIovec,
        iovec_count: *mut i32,
    );
    fn virgl_renderer_force_ctx_0();
    fn virgl_renderer_transfer_write_iov(
        resource_id: u32,
        context_id: u32,
        level: i32,
        stride: u32,
        layer_stride: u32,
        region: *mut RendererBox,
        offset: u64,
        iovecs: *mut RendererIovec,
        iovec_count: u32,
    ) -> i32;
    fn virgl_renderer_transfer_read_iov(
        resource_id: u32,
        context_id: u32,
        level: u32,
        stride: u32,
        layer_stride: u32,
        region: *mut RendererBox,
        offset: u64,
        iovecs: *mut RendererIovec,
        iovec_count: i32,
    ) -> i32;
    fn virgl_renderer_resource_map(
        resource_id: u32,
        mapping: *mut *mut c_void,
        size: *mut u64,
    ) -> i32;
    fn virgl_renderer_resource_unmap(resource_id: u32) -> i32;
    fn virgl_renderer_resource_get_map_info(resource_id: u32, map_info: *mut u32) -> i32;
    fn virgl_renderer_create_fence(fence_id: i32, context_id: u32) -> i32;
    fn virgl_renderer_context_create_fence(
        context_id: u32,
        flags: u32,
        ring_index: u32,
        fence_id: u64,
    ) -> i32;
    fn virgl_renderer_poll();
    fn virgl_renderer_reset();
    fn virgl_renderer_create_handle_for_scanout(
        resource_id: u32,
        width: u32,
        height: u32,
        format: u32,
        padding: u32,
        stride: u32,
        offset: u32,
        handle: *mut *mut c_void,
    ) -> i32;
    fn virgl_renderer_release_handle_for_scanout(handle_type: i32, handle: *mut c_void);
}

extern "C" fn write_fence(cookie: *mut c_void, fence: u32) {
    if cookie.is_null() {
        return;
    }
    // SAFETY: The cookie points to the boxed callback state owned by the live
    // `VirglRenderer`. Cleanup finishes before that box is dropped.
    let state = unsafe { &*cookie.cast::<CallbackState>() };
    if let Ok(mut fences) = state.legacy_fences.lock() {
        fences.push(fence);
    }
    state.wake_coordinator();
}

extern "C" fn write_context_fence(cookie: *mut c_void, context: u32, ring: u32, fence: u64) {
    if cookie.is_null() {
        return;
    }
    // SAFETY: See `write_fence`; both callbacks use the same live cookie.
    let state = unsafe { &*cookie.cast::<CallbackState>() };
    trace_context_fence("callback", context, ring, fence, 0);
    if let Ok(mut fences) = state.context_fences.lock() {
        retire_context_fences(&mut fences, context, ring, fence);
    }
    state.wake_coordinator();
}

struct RendererHealth {
    server: unsafe extern "C" fn() -> bool,
    context: unsafe extern "C" fn(u32) -> bool,
    device_lost: unsafe extern "C" fn(u32) -> bool,
}

impl RendererHealth {
    fn load() -> Result<Self> {
        Self::resolve(|name| {
            // SAFETY: Names are NUL-terminated and the linked renderer stays
            // loaded for the process lifetime. RTLD_DEFAULT searches its exports.
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }
        })
    }

    fn resolve(mut lookup: impl FnMut(&std::ffi::CStr) -> *mut c_void) -> Result<Self> {
        let server = lookup(c"virgl_renderer_is_render_server_alive");
        let context = lookup(c"virgl_renderer_is_context_alive");
        let device_lost = lookup(c"virgl_renderer_is_context_device_lost");
        for (name, address) in [
            ("virgl_renderer_is_render_server_alive", server),
            ("virgl_renderer_is_context_alive", context),
            ("virgl_renderer_is_context_device_lost", device_lost),
        ] {
            if address.is_null() {
                bail!(
                    "loaded virglrenderer is missing required health entry point {name}; rebuild the selected host renderer and VMM together (no fallback)"
                );
            }
        }
        // SAFETY: These are the checked renderer exports with the exact C ABI
        // signatures from our pinned private API; no pointer is null.
        Ok(unsafe {
            Self {
                server: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> bool>(server),
                context: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32) -> bool>(
                    context,
                ),
                device_lost: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32) -> bool>(
                    device_lost,
                ),
            }
        })
    }
}

pub(crate) struct NewBlob {
    pub(crate) resource_id: u32,
    pub(crate) context_id: u32,
    pub(crate) memory: u32,
    pub(crate) flags: u32,
    pub(crate) blob_id: u64,
    pub(crate) size: u64,
    pub(crate) iovecs: Vec<GuestIovec>,
}

struct BlobJob {
    done: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Result<(u32, Box<[RendererIovec]>)>>,
}

/// Returns the list the renderer now points at.
fn create_blob(blob: &NewBlob) -> Result<Box<[RendererIovec]>> {
    let iovecs: Box<[RendererIovec]> = blob
        .iovecs
        .iter()
        .map(|entry| RendererIovec {
            base: entry.host_address as *mut c_void,
            length: entry.length,
        })
        .collect();
    let args = RendererBlobArgs {
        resource_id: blob.resource_id,
        context_id: blob.context_id,
        blob_memory: blob.memory,
        blob_flags: blob.flags,
        blob_id: blob.blob_id,
        size: blob.size,
        iovecs: iovecs.as_ptr(),
        iovec_count: iovecs.len().try_into().context("too many blob iovecs")?,
    };
    // SAFETY: The ABI layout matches virglrenderer.h, and the caller keeps the
    // returned list until the resource is released.
    let status = unsafe { virgl_renderer_resource_create_blob(&raw const args) };
    renderer_status("create blob resource", status)?;
    Ok(iovecs)
}

pub(crate) struct VirglRenderer {
    health: RendererHealth,
    cookie: *mut c_void,
    callback_state: Box<CallbackState>,
    _callbacks: Box<RendererCallbacks>,
    backing_iovecs: Mutex<BTreeMap<u32, Box<[RendererIovec]>>>,
    blob_job: Mutex<Option<BlobJob>>,
}

#[allow(clippy::unused_self)]
impl VirglRenderer {
    pub(crate) fn set_completion_wakeup(&self, wakeup: Option<Box<dyn Fn() + Send + Sync>>) {
        *self
            .callback_state
            .completion_wakeup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = wakeup;
    }

    pub(crate) fn initialize_for_capsets(capsets: &[(u32, &str)]) -> Result<Self> {
        // Resolve private ABI additions before starting the renderer. An older
        // CGL library can otherwise leave a lazy import pointing at address zero.
        let health = RendererHealth::load()?;
        let has_capset = |requested| capsets.iter().any(|&(id, _)| id == requested);
        let classic = has_capset(CAPSET_VIRGL2);
        let callbacks = Box::new(RendererCallbacks {
            version: CALLBACKS_VERSION,
            write_fence: Some(write_fence),
            create_gl_context: ptr::null(),
            destroy_gl_context: ptr::null(),
            make_current: ptr::null(),
            get_drm_fd: None,
            write_context_fence: Some(write_context_fence),
            get_server_fd: None,
            get_egl_display: ptr::null(),
        });
        let mut callback_state = Box::<CallbackState>::default();
        let cookie = (&raw mut *callback_state).cast::<c_void>();
        let mut flags = VIRGL_RENDERER_THREAD_SYNC
            | VIRGL_RENDERER_USE_SURFACELESS
            | VIRGL_RENDERER_USE_GLES
            | VIRGL_RENDERER_USE_EXTERNAL_BLOB
            | VIRGL_RENDERER_ASYNC_FENCE_CB
            | VIRGL_RENDERER_NATIVE_SHARE_TEXTURE;
        if !classic {
            flags |= VIRGL_RENDERER_NO_VIRGL;
        }
        if has_capset(CAPSET_VENUS) {
            flags |= VIRGL_RENDERER_VENUS | VIRGL_RENDERER_RENDER_SERVER;
        }
        if has_capset(CAPSET_NEPTUNE) {
            flags |= VIRGL_RENDERER_NEPTUNE | VIRGL_RENDERER_RENDER_SERVER;
        }
        raise_open_file_limit();
        // SAFETY: `callbacks` matches ABI v4 and remains live for this synchronous initialization. The callbacks stored by
        // virglrenderer are function pointers with static code lifetime.
        let result = crate::renderer_log::redirect(|| unsafe {
            virgl_renderer_init(cookie, flags, &raw const *callbacks)
        })?;
        if result != 0 {
            bail!("virglrenderer graphics initialization failed with status {result}");
        }
        Ok(Self {
            health,
            cookie,
            callback_state,
            _callbacks: callbacks,
            backing_iovecs: Mutex::new(BTreeMap::new()),
            blob_job: Mutex::new(None),
        })
    }

    pub(crate) fn capset(capset_id: u32, name: &str) -> Result<(u32, Vec<u8>)> {
        let mut version = 0;
        let mut size = 0;
        // SAFETY: Both pointers name valid writable u32 values.
        unsafe {
            virgl_renderer_get_cap_set(capset_id, &raw mut version, &raw mut size);
        }
        if size == 0 || size > MAX_CAPSET_BYTES {
            bail!("virglrenderer returned invalid {name} capset size {size}");
        }
        let length: usize = size
            .try_into()
            .with_context(|| format!("{name} capset size does not fit usize"))?;
        let mut bytes = vec![0_u8; length];
        // SAFETY: `bytes` has exactly the size reported for this capset and
        // remains exclusively writable for the duration of the call.
        unsafe {
            virgl_renderer_fill_caps(capset_id, version, bytes.as_mut_ptr().cast());
        }
        Ok((version, bytes))
    }

    pub(crate) fn create_context(
        &self,
        context_id: u32,
        context_flags: u32,
        name: &[u8],
    ) -> Result<()> {
        clear_context_fences(&self.callback_state.context_fences, context_id)?;
        let name_length: u32 = name.len().try_into().context("context name is too long")?;
        // SAFETY: `name` remains readable for `name_length` bytes during this
        // synchronous call, and the renderer copies the name.
        let status = unsafe {
            virgl_renderer_context_create_with_flags(
                context_id,
                context_flags,
                name_length,
                name.as_ptr().cast(),
            )
        };
        renderer_status("create context", status)?;
        crate::frame_timeline::register(context_id, name);
        Ok(())
    }

    pub(crate) fn destroy_context(&self, context_id: u32) {
        crate::frame_timeline::unregister(context_id);
        // SAFETY: The public renderer API accepts any context ID and ignores
        // destruction of renderer-owned state after the call returns.
        unsafe { virgl_renderer_context_destroy(context_id) };
        // Context destruction joins the proxy's callback thread. No callback
        // from this lifetime may arrive after we allow its ID to be reused.
        if let Err(error) = discard_context_fences(&self.callback_state.context_fences, context_id)
        {
            eprintln!("could not clear renderer fence state for context {context_id}: {error:#}");
        }
    }

    /// Make virglrenderer's host context current before a virtio-gpu control
    /// command. Resource creation allocates GL objects synchronously; upstream
    /// QEMU performs this transition for every virgl control command instead
    /// of relying on the context used by the previous guest submission.
    pub(crate) fn force_context_0(&self) {
        // SAFETY: The renderer is initialized and remains owned by this
        // instance. The VMM serializes virtio-gpu control commands.
        unsafe { virgl_renderer_force_ctx_0() };
    }

    pub(crate) fn submit(&self, context_id: u32, bytes: &[u8]) -> Result<()> {
        let _profile = crate::profiling::span("renderer.submit_call", bytes.len() as u64);
        if !bytes.len().is_multiple_of(4) {
            bail!("renderer submission length must be a multiple of four");
        }
        let mut words = Vec::with_capacity(bytes.len() / 4);
        for chunk in bytes.as_chunks::<4>().0 {
            words.push(u32::from_le_bytes(*chunk));
        }
        let context_id: i32 = context_id.try_into().context("context ID exceeds i32")?;
        let dwords: i32 = words.len().try_into().context("submission is too large")?;
        // SAFETY: `words` is aligned, initialized, and immutable to every
        // other thread for the duration of this synchronous call.
        let status =
            unsafe { virgl_renderer_submit_cmd(words.as_mut_ptr().cast(), context_id, dwords) };
        renderer_status("submit command", status)
    }

    pub(crate) fn attach_resource(&self, context_id: u32, resource_id: u32) -> Result<()> {
        let context_id: i32 = context_id.try_into().context("context ID exceeds i32")?;
        let resource_id: i32 = resource_id.try_into().context("resource ID exceeds i32")?;
        // SAFETY: IDs have been validated and the renderer owns both objects.
        unsafe { virgl_renderer_ctx_attach_resource(context_id, resource_id) };
        Ok(())
    }

    pub(crate) fn detach_resource(&self, context_id: u32, resource_id: u32) -> Result<()> {
        let context_id: i32 = context_id.try_into().context("context ID exceeds i32")?;
        let resource_id: i32 = resource_id.try_into().context("resource ID exceeds i32")?;
        // SAFETY: IDs have been validated and the renderer owns both objects.
        unsafe { virgl_renderer_ctx_detach_resource(context_id, resource_id) };
        Ok(())
    }

    pub(crate) fn create_resource_3d(
        &self,
        resource_id: u32,
        info: RendererResource3d,
    ) -> Result<()> {
        let mut args = RendererResourceCreateArgs {
            handle: resource_id,
            target: info.target,
            format: info.format,
            bind: info.bind,
            width: info.width,
            height: info.height,
            depth: info.depth,
            array_size: info.array_size,
            last_level: info.last_level,
            samples: info.samples,
            flags: info.flags,
        };
        let status = unsafe { virgl_renderer_resource_create(&raw mut args, ptr::null_mut(), 0) };
        renderer_status("create classic 3D resource", status)
    }

    pub(crate) fn attach_backing(
        &self,
        resource_id: u32,
        guest_iovecs: &[GuestIovec],
    ) -> Result<()> {
        let mut iovecs: Box<[RendererIovec]> = guest_iovecs
            .iter()
            .map(|entry| RendererIovec {
                base: entry.host_address as *mut c_void,
                length: entry.length,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let count: i32 = iovecs
            .len()
            .try_into()
            .context("too many classic 3D backing iovecs")?;
        let renderer_resource_id: i32 = resource_id
            .try_into()
            .context("classic 3D resource ID exceeds i32")?;
        let status = unsafe {
            virgl_renderer_resource_attach_iov(renderer_resource_id, iovecs.as_mut_ptr(), count)
        };
        renderer_status("attach classic 3D backing", status)?;
        self.backing_iovecs
            .lock()
            .map_err(|_| anyhow::anyhow!("renderer backing-iovec state is poisoned"))?
            .insert(resource_id, iovecs);
        Ok(())
    }

    pub(crate) fn detach_backing(&self, resource_id: u32) -> Result<()> {
        let mut backing = self
            .backing_iovecs
            .lock()
            .map_err(|_| anyhow::anyhow!("renderer backing-iovec state is poisoned"))?;
        if !backing.contains_key(&resource_id) {
            return Ok(());
        }
        let mut iovecs = ptr::null_mut();
        let mut count = 0;
        let renderer_resource_id: i32 = resource_id
            .try_into()
            .context("classic 3D resource ID exceeds i32")?;
        unsafe {
            virgl_renderer_resource_detach_iov(
                renderer_resource_id,
                &raw mut iovecs,
                &raw mut count,
            );
        }
        backing.remove(&resource_id);
        Ok(())
    }

    fn transfer_3d(
        &self,
        context_id: u32,
        resource_id: u32,
        transfer: RendererTransfer3d,
        read: bool,
    ) -> Result<()> {
        let mut region = RendererBox {
            x: transfer.x,
            y: transfer.y,
            z: transfer.z,
            width: transfer.width,
            height: transfer.height,
            depth: transfer.depth,
        };
        let transfer_level: i32 = transfer
            .level
            .try_into()
            .context("classic 3D transfer level exceeds i32")?;
        let status = unsafe {
            if read {
                virgl_renderer_transfer_read_iov(
                    resource_id,
                    context_id,
                    transfer.level,
                    transfer.stride,
                    transfer.layer_stride,
                    &raw mut region,
                    transfer.offset,
                    ptr::null_mut(),
                    0,
                )
            } else {
                virgl_renderer_transfer_write_iov(
                    resource_id,
                    context_id,
                    transfer_level,
                    transfer.stride,
                    transfer.layer_stride,
                    &raw mut region,
                    transfer.offset,
                    ptr::null_mut(),
                    0,
                )
            }
        };
        renderer_status(
            if read {
                "transfer classic 3D resource from host"
            } else {
                "transfer classic 3D resource to host"
            },
            status,
        )
    }

    pub(crate) fn transfer_to_host_3d(
        &self,
        context_id: u32,
        resource_id: u32,
        transfer: RendererTransfer3d,
    ) -> Result<()> {
        self.transfer_3d(context_id, resource_id, transfer, false)
    }

    pub(crate) fn transfer_from_host_3d(
        &self,
        context_id: u32,
        resource_id: u32,
        transfer: RendererTransfer3d,
    ) -> Result<()> {
        self.transfer_3d(context_id, resource_id, transfer, true)
    }

    pub(crate) fn create_classic_scanout_handle(
        &self,
        resource_id: u32,
    ) -> Result<(MetalScanoutHandle, u32, u32)> {
        let renderer_resource_id: i32 = resource_id
            .try_into()
            .context("classic 3D resource ID exceeds i32")?;
        // SAFETY: The ABI structure is plain data and zero is a valid
        // initialization before setting the required structure version.
        let mut info: RendererResourceInfoExt = unsafe { std::mem::zeroed() };
        info.version = RESOURCE_INFO_EXT_VERSION;
        // SAFETY: info is valid writable storage and the resource remains
        // owned by virglrenderer for the duration of this synchronous query.
        let status =
            unsafe { virgl_renderer_resource_get_info_ext(renderer_resource_id, &raw mut info) };
        renderer_status("query classic 3D scanout layout", status)?;

        if info.base.width == 0 || info.base.height == 0 {
            bail!("classic 3D resource {resource_id} returned an invalid scanout size");
        }
        let stride = if info.base.stride == 0 {
            info.base
                .width
                .checked_mul(4)
                .context("classic 3D scanout stride overflow")?
        } else {
            info.base.stride
        };
        let handle = self.create_scanout_handle(
            resource_id,
            info.base.width,
            info.base.height,
            info.base.virgl_format,
            0,
            stride,
            0,
        )?;
        Ok((handle, info.base.width, info.base.height))
    }

    pub(crate) fn create_blob(&self, blob: &NewBlob) -> Result<()> {
        let iovecs = create_blob(blob)?;
        self.keep_blob_iovecs(blob.resource_id, iovecs)
    }

    /// Create a blob on its own thread: the worker answers only once its
    /// context has caught up. Until [`Self::finish_blob`], make no other call
    /// that reaches the renderer. `wake` runs when the answer is in.
    pub(crate) fn start_blob(
        &self,
        blob: NewBlob,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<()> {
        let mut slot = self.blob_job.lock().expect("blob job lock");
        assert!(slot.is_none(), "one blob is created at a time");
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let thread = std::thread::Builder::new()
            .name("renderer-blob".into())
            .spawn(move || {
                let result = objc2::rc::autoreleasepool(|_| create_blob(&blob));
                finished.store(true, Ordering::Release);
                wake();
                result.map(|iovecs| (blob.resource_id, iovecs))
            })
            .context("start the blob thread")?;
        *slot = Some(BlobJob { done, thread });
        Ok(())
    }

    /// True while the renderer belongs to the blob thread.
    pub(crate) fn blob_in_progress(&self) -> bool {
        self.blob_job
            .lock()
            .expect("blob job lock")
            .as_ref()
            .is_some_and(|job| !job.done.load(Ordering::Acquire))
    }

    /// Wait for the blob thread and take its answer.
    pub(crate) fn finish_blob(&self) -> Option<Result<()>> {
        let job = self.blob_job.lock().expect("blob job lock").take()?;
        Some(
            job.thread
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the blob thread panicked")))
                .and_then(|(resource_id, iovecs)| self.keep_blob_iovecs(resource_id, iovecs)),
        )
    }

    /// The renderer keeps the list's address, so the list lives until the
    /// resource is released.
    fn keep_blob_iovecs(&self, resource_id: u32, iovecs: Box<[RendererIovec]>) -> Result<()> {
        if !iovecs.is_empty() {
            self.backing_iovecs
                .lock()
                .map_err(|_| anyhow::anyhow!("renderer backing-iovec state is poisoned"))?
                .insert(resource_id, iovecs);
        }
        Ok(())
    }

    pub(crate) fn unref_resource(&self, resource_id: u32) {
        // A pending query keeps the renderer's object, and the list with it.
        // Detach the list before it is freed.
        if let Err(error) = self.detach_backing(resource_id) {
            eprintln!("could not detach backing of resource {resource_id}: {error:#}");
        }
        // SAFETY: The resource is no longer exposed by the device after this
        // call and the renderer consumes the reference synchronously.
        unsafe { virgl_renderer_resource_unref(resource_id) };
    }

    pub(crate) fn map_resource(&self, resource_id: u32) -> Result<RendererMapping> {
        let _profile = crate::profiling::span("renderer.map_call", 0);
        let mut address = ptr::null_mut();
        let mut length = 0_u64;
        // SAFETY: Both output pointers are valid and initialized.
        let status =
            unsafe { virgl_renderer_resource_map(resource_id, &raw mut address, &raw mut length) };
        renderer_status("map blob resource", status)?;
        if address.is_null() || length == 0 {
            bail!("virglrenderer returned an empty blob mapping");
        }
        let mut map_info = 0;
        // SAFETY: `map_info` is valid writable output storage.
        let status =
            unsafe { virgl_renderer_resource_get_map_info(resource_id, &raw mut map_info) };
        if let Err(error) = renderer_status("get blob map info", status) {
            // SAFETY: Undo the successful mapping before returning the error.
            let _ = unsafe { virgl_renderer_resource_unmap(resource_id) };
            return Err(error);
        }
        Ok(RendererMapping {
            host_address: address as usize,
            length,
            map_info,
        })
    }

    pub(crate) fn unmap_resource(&self, resource_id: u32) -> Result<()> {
        let _profile = crate::profiling::span("renderer.unmap_call", 0);
        // SAFETY: Device bookkeeping guarantees this resource is currently
        // mapped once through this renderer instance.
        let status = unsafe { virgl_renderer_resource_unmap(resource_id) };
        renderer_status("unmap blob resource", status)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_scanout_handle(
        &self,
        resource_id: u32,
        width: u32,
        height: u32,
        format: u32,
        padding: u32,
        stride: u32,
        offset: u32,
    ) -> Result<MetalScanoutHandle> {
        let mut handle = ptr::null_mut();
        // SAFETY: All scalar layout parameters are guest-validated and the
        // output pointer is valid writable storage. A successful returned
        // handle is released by `MetalScanoutHandle::drop`.
        let handle_type = unsafe {
            virgl_renderer_create_handle_for_scanout(
                resource_id,
                width,
                height,
                format,
                padding,
                stride,
                offset,
                &raw mut handle,
            )
        };
        if handle_type != NATIVE_HANDLE_METAL_TEXTURE || handle.is_null() {
            if handle_type != 0 && !handle.is_null() {
                // SAFETY: The renderer returned this owned handle and type.
                unsafe { virgl_renderer_release_handle_for_scanout(handle_type, handle) };
            }
            bail!("virglrenderer could not create a native Metal scanout handle");
        }
        Ok(MetalScanoutHandle { handle })
    }

    pub(crate) fn read_cursor_blob(
        &self,
        resource_id: u32,
        size: u32,
        stride: usize,
        pixels: &mut [u8],
    ) -> Result<()> {
        use objc2::runtime::ProtocolObject;
        use objc2_metal::{
            MTLOrigin, MTLPixelFormat, MTLRegion, MTLResource, MTLSize, MTLStorageMode, MTLTexture,
        };

        let extent = size as usize;
        if extent.checked_mul(4) != Some(stride) || stride.checked_mul(extent) != Some(pixels.len())
        {
            bail!("invalid cursor pixel buffer layout");
        }
        // Virtio's cursor plane uses packed, premultiplied BGRA. Reuse the
        // scanout import so the renderer verifies the shared backing bounds.
        let handle =
            self.create_scanout_handle(resource_id, size, size, 1, 0, stride.try_into()?, 0)?;
        // SAFETY: A successful Metal scanout handle retains an id<MTLTexture>.
        let texture = unsafe { &*handle.as_ptr().cast::<ProtocolObject<dyn MTLTexture>>() };
        if texture.storageMode() != MTLStorageMode::Shared
            || texture.pixelFormat() != MTLPixelFormat::BGRA8Unorm
            || texture.width() != extent
            || texture.height() != extent
        {
            bail!("cursor blob does not export a shared BGRA8 texture of the expected size");
        }
        // The cursor update hands over a completed image. Linux atomic KMS
        // waits for the cursor framebuffer's producer fence before updating
        // its plane. Snapshot the pixels while the imported resource is live.
        // SAFETY: The rectangle fits the shared texture and the slice holds
        // exactly one packed BGRA row for every row in the rectangle.
        unsafe {
            texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                ptr::NonNull::from(pixels).cast(),
                stride,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: extent,
                        height: extent,
                        depth: 1,
                    },
                },
                0,
            );
        }
        Ok(())
    }

    pub(crate) fn create_fence(
        &self,
        context_id: u32,
        ring_index: u8,
        fence_id: u64,
        has_explicit_ring: bool,
    ) -> Result<RendererFence> {
        let target = renderer_fence_target(context_id, ring_index, fence_id, has_explicit_ring)?;
        match target {
            RendererFenceTarget::Legacy { fence_id } => {
                let legacy_id: i32 = fence_id
                    .try_into()
                    .context("legacy fence ID exceeds 31 bits")?;
                // SAFETY: Context zero is virglrenderer's legacy timeline and
                // callback completion is tracked through our live cookie.
                let status = unsafe { virgl_renderer_create_fence(legacy_id, 0) };
                renderer_status("create legacy fence", status)?;
            }
            RendererFenceTarget::Context {
                context_id,
                ring_index,
                fence_id,
            } => {
                register_context_fence(
                    &self.callback_state.context_fences,
                    context_id,
                    ring_index,
                    fence_id,
                )?;
                // Keep the client request ordered. Venus and the external
                // render server may still merge timeline fences internally,
                // so register every fence before submission and retire
                // callbacks by creation order. Requesting mergeability here
                // changes proxy scheduling and can stall DXVK device creation
                // before the first frame.
                // SAFETY: The context is validated by the virtio-gpu device,
                // the ring is normalized below, and callbacks report
                // completion through our live cookie.
                let status = unsafe {
                    virgl_renderer_context_create_fence(
                        context_id,
                        VIRGL_RENDERER_FENCE_FLAGS_ORDERED,
                        ring_index,
                        fence_id,
                    )
                };
                if let Err(error) = renderer_status("create context fence", status) {
                    unregister_context_fence(
                        &self.callback_state.context_fences,
                        context_id,
                        ring_index,
                        fence_id,
                    )?;
                    return Err(error);
                }
            }
        }

        Ok(RendererFence {
            target,
            submitted_at: Instant::now(),
        })
    }

    /// Collect finished fences; `poll_fence` then answers for each of them.
    pub(crate) fn poll_fences(&self) {
        // SAFETY: Poll is serialized by the VMM coordinator thread.
        unsafe { virgl_renderer_poll() };
    }

    pub(crate) fn poll_fence(&self, fence: RendererFence) -> Result<RendererFenceStatus> {
        self.callback_state.poll_fence(fence)
    }

    pub(crate) fn reset(&self) {
        // SAFETY: The VMM has stopped exposing every renderer object before
        // resetting the one initialized renderer instance.
        unsafe { virgl_renderer_reset() };
        // Cancel renderer contexts and join their local callback threads before
        // releasing host backing or allowing context/fence IDs to be reused.
        if let Ok(mut backing) = self.backing_iovecs.lock() {
            backing.clear();
        }
        if let Ok(mut fences) = self.callback_state.context_fences.lock() {
            *fences = ContextFenceState::default();
        }
        if let Ok(mut fences) = self.callback_state.legacy_fences.lock() {
            fences.clear();
        }
    }

    pub(crate) fn check_worker_health(&self) -> Result<()> {
        if let Some(directory) = std::env::var_os("PORTWYN_RENDERER_DEVICE_LOSS_DIR") {
            check_diagnostic_device_loss(std::path::Path::new(&directory))?;
        }
        // SAFETY: The native renderer instance remains initialized for the
        // lifetime of this wrapper. The probe only checks the proxy socket;
        // it does not submit work or mutate renderer state.
        if !unsafe { (self.health.server)() } {
            bail!("virglrenderer process render server disconnected after a worker failure");
        }
        Ok(())
    }

    pub(crate) fn check_context_health(&self, context_id: u32) -> Result<()> {
        // SAFETY: The caller owns this live context. The native query only
        // polls/peeks its socket; it neither consumes commands nor submits work.
        if !unsafe { (self.health.context)(context_id) } {
            bail!("renderer worker disconnected for context {context_id}");
        }
        Ok(())
    }

    /// The worker reports this in the page it shares for this context only.
    pub(crate) fn context_device_lost(&self, context_id: u32) -> bool {
        // SAFETY: The caller owns this live context; the query reads one word.
        unsafe { (self.health.device_lost)(context_id) }
    }
}

/// Render-server workers inherit this limit. macOS starts app and XPC
/// processes with a soft limit of 256 descriptors, and each worker holds one
/// per exported blob and shared-memory buffer of a busy guest app.
fn raise_open_file_limit() {
    // From fxgl/steamac 6ef3992d869e41291bb2841bef2e71ae318d2a02
    // host/launcher/Sources/steamac-vm/VM.swift, Apache-2.0.
    // OPEN_MAX is a compatibility constant, not the kernel's process ceiling.
    let mut per_process: libc::c_int = 0;
    let mut size = std::mem::size_of_val(&per_process);
    // SAFETY: Both output pointers refer to correctly sized writable objects.
    if unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            (&raw mut per_process).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || per_process <= 0
    {
        eprintln!(
            "cannot query renderer open-file ceiling: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid, writable rlimit for this call.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0 {
        eprintln!(
            "cannot query renderer open-file limit: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    let Ok(kernel_limit) = libc::rlim_t::try_from(per_process) else {
        return;
    };
    let wanted = limit.rlim_max.min(kernel_limit);
    if limit.rlim_cur >= wanted {
        return;
    }
    let previous = limit.rlim_cur;
    limit.rlim_cur = wanted;
    // SAFETY: `limit` is a valid rlimit no higher than the current hard limit.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) } == 0 {
        eprintln!("raised open-file limit for renderer workers from {previous} to {wanted}");
    } else {
        eprintln!(
            "cannot raise renderer open-file limit to {wanted}: {}",
            std::io::Error::last_os_error()
        );
    }
}

fn check_diagnostic_device_loss(directory: &std::path::Path) -> Result<()> {
    for entry in std::fs::read_dir(directory).context("device-loss diagnostic directory")? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "lost")
            || path
                .file_stem()
                .and_then(|pid| pid.to_str())
                .and_then(|pid| pid.parse::<u32>().ok())
                .is_none()
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        if entry.metadata()?.len() > 1024 {
            bail!("invalid device-loss diagnostic report");
        }
        let report = std::fs::read_to_string(&path)?;
        bail!("renderer device-loss diagnostic: {}", report.trim());
    }
    Ok(())
}

impl Drop for MetalScanoutHandle {
    fn drop(&mut self) {
        // SAFETY: This wrapper exclusively owns the retained handle returned
        // by virglrenderer and drops exactly once.
        unsafe {
            virgl_renderer_release_handle_for_scanout(NATIVE_HANDLE_METAL_TEXTURE, self.handle);
        }
    }
}

fn renderer_fence_target(
    context_id: u32,
    ring_index: u8,
    fence_id: u64,
    has_explicit_ring: bool,
) -> Result<RendererFenceTarget> {
    if context_id == 0 {
        if has_explicit_ring {
            bail!("legacy context-zero fence cannot name a context ring");
        }
        let fence_id: u32 = fence_id.try_into().context("legacy fence ID exceeds u32")?;
        return Ok(RendererFenceTarget::Legacy { fence_id });
    }

    Ok(RendererFenceTarget::Context {
        context_id,
        ring_index: if has_explicit_ring {
            u32::from(ring_index)
        } else {
            0
        },
        fence_id,
    })
}

fn renderer_status(operation: &str, status: i32) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        bail!("virglrenderer could not {operation}: status {status}")
    }
}

fn register_context_fence(
    fences: &Mutex<ContextFenceState>,
    context_id: u32,
    ring_index: u32,
    fence_id: u64,
) -> Result<()> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer context-fence state is poisoned"))?;
    let target = (context_id, ring_index, fence_id);
    if fences.completed.contains(&target)
        || fences
            .pending
            .get(&(context_id, ring_index))
            .is_some_and(|pending| pending.contains(&fence_id))
    {
        bail!(
            "renderer context fence {fence_id} is already pending or completed on context {context_id} ring {ring_index}"
        );
    }
    let pending = fences.pending.entry((context_id, ring_index)).or_default();
    pending.push_back(fence_id);
    trace_context_fence("register", context_id, ring_index, fence_id, pending.len());
    Ok(())
}

fn unregister_context_fence(
    fences: &Mutex<ContextFenceState>,
    context_id: u32,
    ring_index: u32,
    fence_id: u64,
) -> Result<()> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer context-fence state is poisoned"))?;
    let key = (context_id, ring_index);
    let remove_queue = if let Some(pending) = fences.pending.get_mut(&key) {
        if let Some(position) = pending.iter().position(|value| *value == fence_id) {
            pending.remove(position);
        }
        pending.is_empty()
    } else {
        false
    };
    if remove_queue {
        fences.pending.remove(&key);
    }
    fences.completed.remove(&(context_id, ring_index, fence_id));
    Ok(())
}

fn retire_context_fences(
    fences: &mut ContextFenceState,
    context_id: u32,
    ring_index: u32,
    callback_fence_id: u64,
) {
    let key = (context_id, ring_index);
    let Some(pending) = fences.pending.get_mut(&key) else {
        return;
    };
    let Some(position) = pending.iter().position(|value| *value == callback_fence_id) else {
        return;
    };
    let retired_count = position + 1;
    fences.completed.extend(
        pending
            .drain(..retired_count)
            .map(|fence_id| (context_id, ring_index, fence_id)),
    );
    if pending.is_empty() {
        fences.pending.remove(&key);
    }
    trace_context_fence(
        "retire",
        context_id,
        ring_index,
        callback_fence_id,
        retired_count,
    );
}

fn take_context_fence_completion(
    fences: &Mutex<ContextFenceState>,
    expected: (u32, u32, u64),
) -> Result<bool> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer context-fence state is poisoned"))?;
    let completed = fences.completed.remove(&expected);
    if completed {
        trace_context_fence("consume", expected.0, expected.1, expected.2, 0);
    }
    Ok(completed)
}

fn clear_context_fences(fences: &Mutex<ContextFenceState>, context_id: u32) -> Result<()> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer context-fence state is poisoned"))?;
    if fences
        .pending
        .iter()
        .any(|(&(context, _), pending)| context == context_id && !pending.is_empty())
    {
        bail!("renderer context {context_id} still has pending fences");
    }
    discard_context_fences_locked(&mut fences, context_id);
    Ok(())
}

fn discard_context_fences(fences: &Mutex<ContextFenceState>, context_id: u32) -> Result<()> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer context-fence state is poisoned"))?;
    discard_context_fences_locked(&mut fences, context_id);
    Ok(())
}

fn discard_context_fences_locked(fences: &mut ContextFenceState, context_id: u32) {
    fences
        .pending
        .retain(|&(context, _), _| context != context_id);
    fences
        .completed
        .retain(|&(context, _, _)| context != context_id);
}

fn remove_legacy_fence(fences: &Mutex<Vec<u32>>, expected: u32) -> Result<bool> {
    let mut fences = fences
        .lock()
        .map_err(|_| anyhow::anyhow!("renderer legacy-fence state is poisoned"))?;
    Ok(fences
        .iter()
        .position(|value| *value == expected)
        .map(|index| fences.swap_remove(index))
        .is_some())
}

impl Drop for VirglRenderer {
    fn drop(&mut self) {
        self.finish_blob();
        // SAFETY: This cookie identifies the one successful initialization
        // owned by this wrapper. Drop executes exactly once.
        unsafe { virgl_renderer_cleanup(self.cookie) };
    }
}

fn smoke_venus_instance(renderer: &VirglRenderer) -> Result<()> {
    // Context creation only queues a worker request. Even a CPU fence alone
    // can succeed without the loader opening the ICD. Create an instance and
    // require the decoder to resolve its handle before retiring the fence.
    // Pinned Venus vn_protocol_renderer_instance.h, no reply stream.
    let words: &[u32] = &[
        0, 0, // vkCreateInstance, command flags
        1, 0, // pCreateInfo present
        1, 0, 0, 0, // VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, pNext, flags
        0, 0, // pApplicationInfo
        0, 0, 0, // no layers
        0, 0, 0, // no extensions
        0, 0, // pAllocator
        1, 0, 7, 0, // pInstance present, object ID 7
        1, 0, 7, 0, 0, 0, // vkDestroyInstance, command flags, ID 7, pAllocator
    ];
    let stream: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    renderer.submit(1, &stream)?;
    smoke_worker_fence(renderer, 1)
}

fn smoke_blob_thread(renderer: &VirglRenderer) -> Result<()> {
    const SIZE: u64 = 64 * 1024;
    let (wake, woken) = std::sync::mpsc::channel();
    renderer.start_blob(
        NewBlob {
            resource_id: 1,
            context_id: 1,
            memory: 2, // VIRGL_RENDERER_BLOB_MEM_HOST3D
            flags: 1,  // VIRGL_RENDERER_BLOB_FLAG_USE_MAPPABLE
            blob_id: 0,
            size: SIZE,
            iovecs: Vec::new(),
        },
        move || {
            let _ = wake.send(());
        },
    )?;
    woken
        .recv_timeout(Duration::from_secs(10))
        .context("the blob thread did not answer")?;
    renderer.finish_blob().context("no blob was created")??;
    let mapping = renderer.map_resource(1)?;
    renderer.unmap_resource(1)?;
    renderer.unref_resource(1);
    if mapping.length < SIZE {
        bail!("the blob is too small: {}", mapping.length);
    }
    Ok(())
}

fn smoke_worker_fence(renderer: &VirglRenderer, fence_id: u64) -> Result<()> {
    let fence = renderer.create_fence(1, 0, fence_id, true)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while {
        renderer.poll_fences();
        renderer.poll_fence(fence)? == RendererFenceStatus::Pending
    } {
        renderer.check_context_health(1)?;
        if Instant::now() >= deadline {
            bail!("timed out waiting for render worker smoke fence");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    renderer.check_context_health(1)
}

pub(super) fn host_smoke() -> Result<()> {
    let capsets = [
        #[cfg(feature = "virgl-cgl")]
        (CAPSET_VIRGL, "VirGL"),
        #[cfg(feature = "virgl-cgl")]
        (CAPSET_VIRGL2, "VirGL2"),
        (CAPSET_VENUS, "Venus"),
        (CAPSET_NEPTUNE, "Neptune"),
    ];
    let renderer = VirglRenderer::initialize_for_capsets(&capsets)?;
    println!("native renderer initialized");
    for (id, name) in capsets {
        let (version, capset) = VirglRenderer::capset(id, name)?;
        let digest = Sha256::digest(&capset);
        println!("{name} capset id: {id}");
        println!("{name} capset version: {version}");
        println!("{name} capset bytes: {}", capset.len());
        println!("{name} capset sha256: {digest:x}");
    }
    renderer.create_context(1, CAPSET_VENUS, b"portwyn-venus-host-smoke")?;
    let result = smoke_venus_instance(&renderer).and_then(|()| smoke_blob_thread(&renderer));
    renderer.destroy_context(1);
    result.context("Venus worker Vulkan instance smoke failed")?;
    println!("Venus render worker context lifecycle passed");
    renderer.create_context(1, CAPSET_NEPTUNE, b"portwyn-neptune-host-smoke")?;
    let result = smoke_worker_fence(&renderer, 2);
    renderer.destroy_context(1);
    result.context("Neptune worker CPU fence failed")?;
    println!("Neptune render worker context lifecycle passed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn renderer_file_limit_uses_kernel_ceiling() {
        const CHILD: &str = "PORTWYN_TEST_RENDERER_FILE_LIMIT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "virgl::tests::renderer_file_limit_uses_kernel_ceiling",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // Only this subprocess changes its limits; parallel tests and the VMM
        // running the player's game keep their inherited limits.
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: The pointer addresses a writable rlimit.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) },
            0
        );
        limit.rlim_cur = 256.min(limit.rlim_max);
        // SAFETY: This changes only the test subprocess's soft limit.
        assert_eq!(
            unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) },
            0
        );
        raise_open_file_limit();
        // SAFETY: The pointer addresses a writable rlimit.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) },
            0
        );
        let mut kernel_limit: libc::c_int = 0;
        let mut size = std::mem::size_of_val(&kernel_limit);
        // SAFETY: Both outputs have the sizes supplied to sysctlbyname.
        assert_eq!(
            unsafe {
                libc::sysctlbyname(
                    c"kern.maxfilesperproc".as_ptr(),
                    (&raw mut kernel_limit).cast(),
                    &raw mut size,
                    std::ptr::null_mut(),
                    0,
                )
            },
            0
        );
        assert_eq!(
            limit.rlim_cur,
            limit
                .rlim_max
                .min(libc::rlim_t::try_from(kernel_limit).unwrap())
        );
        if limit.rlim_cur > 10_241 {
            let file = std::fs::File::open("/dev/null").unwrap();
            // SAFETY: Duplicate this live fd at an index beyond the old cap.
            let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 10_240) };
            assert!(fd >= 10_240, "{}", std::io::Error::last_os_error());
            // SAFETY: This fd belongs to the subprocess and is closed once.
            assert_eq!(unsafe { libc::close(fd) }, 0);
        }
    }

    #[test]
    fn destroyed_context_can_reuse_ids_after_unsignalled_fences() {
        let fences = Mutex::new(ContextFenceState::default());
        register_context_fence(&fences, 21, 0, 1).unwrap();
        register_context_fence(&fences, 21, 3, 2).unwrap();
        register_context_fence(&fences, 22, 0, 1).unwrap();
        assert!(clear_context_fences(&fences, 21).is_err());
        discard_context_fences(&fences, 21).unwrap();
        clear_context_fences(&fences, 21).unwrap();
        retire_context_fences(&mut fences.lock().unwrap(), 21, 0, 1);
        assert!(!take_context_fence_completion(&fences, (21, 0, 1)).unwrap());
        register_context_fence(&fences, 21, 0, 1).unwrap();
        assert!(!take_context_fence_completion(&fences, (21, 0, 1)).unwrap());
        assert!(clear_context_fences(&fences, 22).is_err());
    }

    #[test]
    fn long_compile_keeps_fence_registered_until_real_completion() {
        let state = CallbackState::default();
        let mut fence = RendererFence::test_context(21, 0, 98);
        fence.submitted_at -= Duration::from_secs(1800);
        register_context_fence(&state.context_fences, 21, 0, 98).unwrap();
        assert!(fence.waiting_for(Instant::now()) >= Duration::from_secs(1800));
        assert_eq!(
            state.poll_fence(fence).unwrap(),
            RendererFenceStatus::Pending
        );
        assert!(clear_context_fences(&state.context_fences, 21).is_err());
        retire_context_fences(&mut state.context_fences.lock().unwrap(), 21, 0, 98);
        assert_eq!(
            state.poll_fence(fence).unwrap(),
            RendererFenceStatus::Complete
        );
    }

    #[test]
    fn diagnostic_requests_do_not_report_device_loss() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("12.request"), "submit").unwrap();
        std::fs::write(directory.path().join("notes.lost"), "unrelated").unwrap();
        check_diagnostic_device_loss(directory.path()).unwrap();
    }

    #[test]
    #[cfg(feature = "virgl-cgl")]
    fn cgl_loaded_renderer_has_health_abi_without_egl() {
        let health =
            RendererHealth::load().expect("CGL renderer must carry the current health ABI");
        // SAFETY: The native library supports health queries before init: no
        // proxy means healthy, and an absent context must return false.
        unsafe {
            assert!((health.server)());
            assert!(!(health.context)(u32::MAX));
            assert!(!(health.device_lost)(u32::MAX));
        }
    }

    #[test]
    fn cgl_health_rejects_old_renderer_before_calling_missing_export() {
        unsafe extern "C" fn server() -> bool {
            true
        }
        let result = RendererHealth::resolve(|name| {
            if name == c"virgl_renderer_is_render_server_alive" {
                server as *const () as *mut c_void
            } else {
                std::ptr::null_mut()
            }
        });
        let error = result.err().expect("old CGL ABI must fail").to_string();
        assert!(error.contains("virgl_renderer_is_context_alive"));
        assert!(error.contains("no fallback"));
    }

    #[test]
    fn cgl_health_preserves_live_and_failed_context_results() {
        unsafe extern "C" fn server() -> bool {
            true
        }
        unsafe extern "C" fn context(id: u32) -> bool {
            id == 7
        }
        let health = RendererHealth::resolve(|name| {
            if name == c"virgl_renderer_is_render_server_alive" {
                server as *const () as *mut c_void
            } else {
                context as *const () as *mut c_void
            }
        })
        .unwrap();
        // SAFETY: The resolver above supplies these exact static test functions.
        unsafe {
            assert!((health.server)());
            assert!((health.context)(7));
            assert!(!(health.context)(8));
        }
    }

    #[test]
    fn diagnostic_loss_keeps_the_worker_and_original_error_in_the_failure() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("12.lost"),
            "VK_ERROR_DEVICE_LOST pid=12 point=submit\n",
        )
        .unwrap();
        let error = check_diagnostic_device_loss(directory.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("VK_ERROR_DEVICE_LOST pid=12 point=submit"));
    }

    #[test]
    fn fence_callbacks_wake_after_recording_completion() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let wakes = Arc::new(AtomicUsize::new(0));
        let mut state = CallbackState::default();
        let observed = Arc::clone(&wakes);
        *state.completion_wakeup.lock().unwrap() = Some(Box::new(move || {
            observed.fetch_add(1, Ordering::SeqCst);
        }));
        register_context_fence(&state.context_fences, 7, 1, 90).unwrap();
        register_context_fence(&state.context_fences, 7, 2, 10).unwrap();
        let cookie = (&raw mut state).cast::<c_void>();
        write_context_fence(cookie, 7, 1, 90);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert!(take_context_fence_completion(&state.context_fences, (7, 1, 90)).unwrap());
        assert!(!take_context_fence_completion(&state.context_fences, (7, 2, 10)).unwrap());
        write_fence(cookie, 12);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        assert!(remove_legacy_fence(&state.legacy_fences, 12).unwrap());
        *state.completion_wakeup.lock().unwrap() = None;
        write_context_fence(cookie, 7, 2, 10);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn context_fence_without_ring_flag_uses_context_ring_zero() {
        assert_eq!(
            renderer_fence_target(7, 19, 42, false).unwrap(),
            RendererFenceTarget::Context {
                context_id: 7,
                ring_index: 0,
                fence_id: 42,
            }
        );
    }

    #[test]
    fn context_fence_with_ring_flag_preserves_ring() {
        assert_eq!(
            renderer_fence_target(7, 19, 42, true).unwrap(),
            RendererFenceTarget::Context {
                context_id: 7,
                ring_index: 19,
                fence_id: 42,
            }
        );
    }

    #[test]
    fn context_zero_selects_legacy_timeline() {
        assert_eq!(
            renderer_fence_target(0, 0, 42, false).unwrap(),
            RendererFenceTarget::Legacy { fence_id: 42 }
        );
        assert!(renderer_fence_target(0, 1, 42, true).is_err());
    }

    #[test]
    fn merged_context_callback_retires_prior_fences_in_creation_order() {
        let fences = Mutex::new(ContextFenceState::default());
        register_context_fence(&fences, 7, 3, 90).unwrap();
        register_context_fence(&fences, 7, 3, 10).unwrap();
        register_context_fence(&fences, 7, 3, 80).unwrap();

        retire_context_fences(&mut fences.lock().unwrap(), 7, 3, 80);

        assert!(take_context_fence_completion(&fences, (7, 3, 90)).unwrap());
        assert!(take_context_fence_completion(&fences, (7, 3, 10)).unwrap());
        assert!(take_context_fence_completion(&fences, (7, 3, 80)).unwrap());
    }

    #[test]
    fn completed_callback_does_not_retire_a_future_lower_id_fence() {
        let fences = Mutex::new(ContextFenceState::default());
        register_context_fence(&fences, 5, 0, 500).unwrap();
        retire_context_fences(&mut fences.lock().unwrap(), 5, 0, 500);
        assert!(take_context_fence_completion(&fences, (5, 0, 500)).unwrap());

        register_context_fence(&fences, 5, 0, 1).unwrap();
        assert!(!take_context_fence_completion(&fences, (5, 0, 1)).unwrap());
        retire_context_fences(&mut fences.lock().unwrap(), 5, 0, 1);
        assert!(take_context_fence_completion(&fences, (5, 0, 1)).unwrap());
    }

    #[test]
    fn context_fence_retirement_is_isolated_by_ring() {
        let fences = Mutex::new(ContextFenceState::default());
        register_context_fence(&fences, 9, 0, 1).unwrap();
        register_context_fence(&fences, 9, 1, 2).unwrap();
        retire_context_fences(&mut fences.lock().unwrap(), 9, 1, 2);

        assert!(!take_context_fence_completion(&fences, (9, 0, 1)).unwrap());
        assert!(take_context_fence_completion(&fences, (9, 1, 2)).unwrap());
    }
}
