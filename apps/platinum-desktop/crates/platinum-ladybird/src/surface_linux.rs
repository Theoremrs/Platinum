//! Native Linux shared-surface backend (`DMA-BUF` + `memfd` SHM) matching
//! Ladybird `2026.49.1` (`Libraries/LibGfx/SharedImage.cpp`) (`LB-C1`, `TR-PTL-06`–`TR-PTL-09`).
//!
//! - Primary zero-copy path: [`LinuxDmaBufHandle`] holding kernel `DMA-BUF`
//!   [`OwnedFd`] objects, `DMA_BUF_IOCTL_SYNC` coherency bracketing, and explicit
//!   `sync_file` acquire-fence `poll(2)` waiting (`0 CPU copies, 0 GPU copies`).
//! - SHM fallback path: [`LinuxMemfdBacking`] backed by `memfd_create` / incoming
//!   `SCM_RIGHTS` FD mapped via `mmap(MAP_SHARED)` with RAII `munmap` on drop.
//! - Multi-reader GPU-completion lease exclusion via [`LinuxSharedSurfaceBridge`].

#![cfg(target_os = "linux")]

use std::ffi::{CStr, c_int, c_ulong, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{self, NonNull};

use platinum_core::browser::{
    FrameGeneration, FrameSurfaceDescriptor, MAX_FRAME_SLOTS, ReaderLeaseToken,
};
use platinum_core::identity::{
    BrowserPageId, PresentationId, ProcessGeneration, ResizeGeneration, ViewGeneration,
};

use crate::surface::{
    LinuxDmaBufDescriptor, LinuxShmDescriptor, LinuxSurfaceImportCoordinator,
    LinuxSurfaceTransport, SurfaceBridgeError,
};

// Linux UAPI constants (`linux/dma-buf.h`, `sys/mman.h`, `poll.h`)
const DMA_BUF_SYNC_READ: u64 = 1 << 0;
const DMA_BUF_SYNC_WRITE: u64 = 1 << 1;
const DMA_BUF_SYNC_START: u64 = 0 << 2;
const DMA_BUF_SYNC_END: u64 = 1 << 2;
// `_IOW('b', 0, struct dma_buf_sync)` where `sizeof(dma_buf_sync) == 8`
const DMA_BUF_IOCTL_SYNC: c_ulong = 0x4008_6200;

const PROT_READ: c_int = 0x1;
const PROT_WRITE: c_int = 0x2;
const MAP_SHARED: c_int = 0x01;
const MAP_FAILED: *mut c_void = !0usize as *mut c_void;
const MFD_CLOEXEC: u32 = 0x0001;
const MFD_ALLOW_SEALING: u32 = 0x0002;
const POLLIN: i16 = 0x0001;
const SEEK_END: c_int = 2;
const F_GET_SEALS: c_int = 1034;
const F_SEAL_SHRINK: c_int = 0x0002;
const F_SEAL_WRITE: c_int = 0x0008;

#[repr(C)]
struct DmaBufSync {
    flags: u64,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn memfd_create(name: *const std::ffi::c_char, flags: u32) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, length: usize) -> c_int;
}

/// Owned Linux `DMA-BUF` handle imported from Ladybird over Unix `SCM_RIGHTS`.
pub struct LinuxDmaBufHandle {
    pub descriptor: LinuxDmaBufDescriptor,
    pub objects: Vec<OwnedFd>,
    pub acquire_fence: Option<OwnedFd>,
}

impl LinuxDmaBufHandle {
    /// Construct and validate a `DMA-BUF` handle against its descriptor.
    pub fn new(
        descriptor: LinuxDmaBufDescriptor,
        objects: Vec<OwnedFd>,
        acquire_fence: Option<OwnedFd>,
    ) -> Result<Self, SurfaceBridgeError> {
        descriptor.validate()?;
        if objects.len() != descriptor.object_count {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "DMA-BUF FD count mismatch: descriptor expects {}, received {}",
                descriptor.object_count,
                objects.len()
            )));
        }
        Ok(Self {
            descriptor,
            objects,
            acquire_fence,
        })
    }

    /// Wait on the optional explicit `sync_file` acquire fence via `poll(2)`.
    /// Returns `Ok(true)` if signaled (or if no fence was attached), `Ok(false)` on timeout.
    pub fn wait_acquire_fence(&self, timeout_ms: i32) -> Result<bool, SurfaceBridgeError> {
        let Some(ref fence) = self.acquire_fence else {
            return Ok(true);
        };
        loop {
            let mut pfd = PollFd {
                fd: fence.as_raw_fd(),
                events: POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid stack `pollfd` array of length 1 for the duration of `poll`.
            let rc = unsafe { poll(&mut pfd, 1, timeout_ms) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "DMA-BUF acquire fence poll failed: {err}"
                )));
            }
            return Ok(rc > 0 && (pfd.revents & POLLIN) != 0);
        }
    }

    fn sync_coherency_flag(&self, rw_flag: u64, start: bool) -> Result<(), SurfaceBridgeError> {
        let mut sync = DmaBufSync {
            flags: rw_flag
                | if start {
                    DMA_BUF_SYNC_START
                } else {
                    DMA_BUF_SYNC_END
                },
        };
        for (idx, fd) in self.objects.iter().enumerate() {
            loop {
                // SAFETY: `fd` is a valid open DMA-BUF descriptor and `sync` matches `struct dma_buf_sync`.
                let rc = unsafe {
                    ioctl(
                        fd.as_raw_fd(),
                        DMA_BUF_IOCTL_SYNC,
                        &mut sync as *mut DmaBufSync,
                    )
                };
                if rc == 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if start {
                    let mut rollback = DmaBufSync {
                        flags: rw_flag | DMA_BUF_SYNC_END,
                    };
                    for prev in &self.objects[..idx] {
                        // SAFETY: Rolling back already-started DMA-BUF sync bracket on earlier FDs.
                        let _ = unsafe {
                            ioctl(
                                prev.as_raw_fd(),
                                DMA_BUF_IOCTL_SYNC,
                                &mut rollback as *mut DmaBufSync,
                            )
                        };
                    }
                }
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "DMA_BUF_IOCTL_SYNC(start={start}) failed: {err}"
                )));
            }
        }
        Ok(())
    }

    /// Issue `DMA_BUF_IOCTL_SYNC` on every backing FD (`start = true` before access,
    /// `start = false` after access) so CPU/GPU cache coherency is explicitly bracketed.
    pub fn sync_read_coherency(&self, start: bool) -> Result<(), SurfaceBridgeError> {
        self.sync_coherency_flag(DMA_BUF_SYNC_READ, start)
    }

    /// Issue `DMA_BUF_IOCTL_SYNC` for write coherency.
    pub fn sync_write_coherency(&self, start: bool) -> Result<(), SurfaceBridgeError> {
        self.sync_coherency_flag(DMA_BUF_SYNC_WRITE, start)
    }
}

/// Owned Linux `memfd` shared-memory backing store mapped via `mmap(MAP_SHARED)`.
pub struct LinuxMemfdBacking {
    pub descriptor: LinuxShmDescriptor,
    fd: OwnedFd,
    mapping: NonNull<u8>,
    len: usize,
    immutable_sealed: bool,
}

// SAFETY: `LinuxMemfdBacking` owns its kernel FD and `mmap` region exclusively;
// concurrent access is coordinated through `&self` / `&mut self` and `FrameLeasePool`.
unsafe impl Send for LinuxMemfdBacking {}

impl LinuxMemfdBacking {
    /// Allocate a fresh anonymous `memfd` backing sized for `descriptor`.
    pub fn allocate(descriptor: LinuxShmDescriptor) -> Result<Self, SurfaceBridgeError> {
        descriptor.validate()?;
        let name: &CStr = c"platinum-ladybird-shm";
        // SAFETY: `name` is a valid NUL-terminated static C string.
        let raw_fd = unsafe { memfd_create(name.as_ptr(), MFD_CLOEXEC | MFD_ALLOW_SEALING) };
        if raw_fd < 0 {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "memfd_create failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: `raw_fd` was just returned by `memfd_create` and is owned by us.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let len_i64 = i64::try_from(descriptor.byte_len)
            .map_err(|_| SurfaceBridgeError::NativeGpu("memfd byte_len exceeds i64::MAX".into()))?;
        // SAFETY: `fd` is a valid writable anonymous `memfd`.
        if unsafe { ftruncate(fd.as_raw_fd(), len_i64) } != 0 {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "ftruncate(memfd, {}) failed: {}",
                descriptor.byte_len,
                std::io::Error::last_os_error()
            )));
        }
        Self::map_fd_with_prot(descriptor, fd, PROT_READ | PROT_WRITE, true)
    }

    /// Map an incoming `memfd` / SHM FD received from Ladybird over `SCM_RIGHTS` read-only,
    /// validating actual kernel file length before `mmap` to prevent `SIGBUS` (`RUST-004`).
    pub fn from_fd(
        descriptor: LinuxShmDescriptor,
        fd: OwnedFd,
    ) -> Result<Self, SurfaceBridgeError> {
        descriptor.validate()?;
        // SAFETY: `fd` is an open file descriptor; `lseek(SEEK_END)` queries backing file length.
        let actual_size = unsafe { lseek(fd.as_raw_fd(), 0, SEEK_END) };
        if actual_size < 0 || (actual_size as u64) < (descriptor.byte_len as u64) {
            return Err(SurfaceBridgeError::InvalidPixelBufferLength {
                expected: descriptor.byte_len,
                actual: usize::try_from(actual_size.max(0)).unwrap_or(0),
            });
        }
        // SAFETY: `fcntl(F_GET_SEALS)` inspects `memfd` seals without mutating descriptor state.
        let seals = unsafe { fcntl(fd.as_raw_fd(), F_GET_SEALS) };
        let immutable_sealed = seals >= 0
            && (seals & (F_SEAL_SHRINK | F_SEAL_WRITE)) == (F_SEAL_SHRINK | F_SEAL_WRITE);
        Self::map_fd_with_prot(descriptor, fd, PROT_READ, immutable_sealed)
    }

    fn map_fd_with_prot(
        descriptor: LinuxShmDescriptor,
        fd: OwnedFd,
        prot: c_int,
        immutable_sealed: bool,
    ) -> Result<Self, SurfaceBridgeError> {
        // SAFETY: `fd` length was verified `>= descriptor.byte_len > 0`.
        let ptr = unsafe {
            mmap(
                ptr::null_mut(),
                descriptor.byte_len,
                prot,
                MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == MAP_FAILED || ptr.is_null() {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "mmap(memfd, {}) failed: {}",
                descriptor.byte_len,
                std::io::Error::last_os_error()
            )));
        }
        let mapping = NonNull::new(ptr.cast::<u8>())
            .ok_or_else(|| SurfaceBridgeError::NativeGpu("mmap returned null pointer".into()))?;
        let len = descriptor.byte_len;
        Ok(Self {
            descriptor,
            fd,
            mapping,
            len,
            immutable_sealed,
        })
    }

    /// Borrow the raw file descriptor for Vulkan/EGL/IPC export.
    #[must_use]
    pub fn raw_fd(&self) -> c_int {
        self.fd.as_raw_fd()
    }

    /// Copy an owned snapshot of the mapped SHM pixel buffer without creating a long-lived
    /// Rust `&[u8]` alias over unsealed cross-process shared memory (`RUST-004`).
    #[must_use]
    pub fn read_bytes_snapshot(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.len];
        // SAFETY: `mapping` is readable for `self.len` bytes (verified via `ftruncate`/`lseek`
        // and `F_SEAL_SHRINK` or local ownership), and `out` is a distinct heap buffer.
        unsafe {
            ptr::copy_nonoverlapping(self.mapping.as_ptr(), out.as_mut_ptr(), self.len);
        }
        out
    }

    /// Borrow the mapped pixel buffer directly ONLY when the `memfd` is locally owned
    /// or kernel-sealed (`F_SEAL_SHRINK | F_SEAL_WRITE`) against concurrent mutation.
    #[must_use]
    pub fn as_sealed_bytes(&self) -> Option<&[u8]> {
        if !self.immutable_sealed {
            return None;
        }
        // SAFETY: Kernel seals (`F_SEAL_SHRINK | F_SEAL_WRITE`) or exclusive local ownership
        // guarantee the mapped region cannot shrink or be concurrently mutated.
        Some(unsafe { std::slice::from_raw_parts(self.mapping.as_ptr(), self.len) })
    }
}

impl Drop for LinuxMemfdBacking {
    fn drop(&mut self) {
        // SAFETY: `mapping` and `len` were returned by `mmap` in `from_fd` and unmapped once here.
        let _ = unsafe { munmap(self.mapping.as_ptr().cast::<c_void>(), self.len) };
    }
}

/// Native Linux backing stored inside one ring slot of [`LinuxSharedSurfaceBridge`].
pub enum LinuxNativeBacking {
    DmaBuf(LinuxDmaBufHandle),
    MemfdShm(LinuxMemfdBacking),
}

/// Native Linux shared-surface bridge pairing kernel `DMA-BUF` / `memfd` backing slots
/// with [`LinuxSurfaceImportCoordinator`] generation fencing and GPU reader lease exclusion.
pub struct LinuxSharedSurfaceBridge {
    coordinator: LinuxSurfaceImportCoordinator,
    slots: [Option<LinuxNativeBacking>; MAX_FRAME_SLOTS],
}

impl LinuxSharedSurfaceBridge {
    /// Construct a native Linux shared-surface bridge for `page_id`.
    #[must_use]
    pub fn new(page_id: BrowserPageId) -> Self {
        Self {
            coordinator: LinuxSurfaceImportCoordinator::new(page_id),
            slots: std::array::from_fn(|_| None),
        }
    }

    /// Bump expected resize generation fence.
    pub fn bump_resize_generation(&mut self) -> ResizeGeneration {
        self.coordinator.bump_resize_generation()
    }

    /// Bump expected process generation fence.
    pub fn bump_process_generation(&mut self) -> ProcessGeneration {
        self.coordinator.bump_process_generation()
    }

    /// Bump expected view generation fence.
    pub fn bump_view_generation(&mut self) -> ViewGeneration {
        self.coordinator.bump_view_generation()
    }

    /// Publish an incoming zero-copy `DMA-BUF` handle into an unleased ring slot.
    pub fn publish_dma_buf(
        &mut self,
        handle: LinuxDmaBufHandle,
        generation: FrameGeneration,
        acquire_timeout_ms: i32,
    ) -> Result<usize, SurfaceBridgeError> {
        if !handle.wait_acquire_fence(acquire_timeout_ms)? {
            return Err(SurfaceBridgeError::NativeGpu(
                "DMA-BUF acquire fence timed out before frame import".into(),
            ));
        }
        let transport = LinuxSurfaceTransport::DmaBuf(handle.descriptor.clone());
        let slot = self.coordinator.publish_transport(transport, generation)?;
        self.slots[slot] = Some(LinuxNativeBacking::DmaBuf(handle));
        Ok(slot)
    }

    /// Publish an incoming `memfd` SHM backing into an unleased ring slot.
    pub fn publish_memfd_shm(
        &mut self,
        backing: LinuxMemfdBacking,
        generation: FrameGeneration,
    ) -> Result<usize, SurfaceBridgeError> {
        let transport = LinuxSurfaceTransport::MemfdShm(backing.descriptor.clone());
        let slot = self.coordinator.publish_transport(transport, generation)?;
        self.slots[slot] = Some(LinuxNativeBacking::MemfdShm(backing));
        Ok(slot)
    }

    /// Acquire a GPU reader lease on the latest ready Linux surface slot.
    pub fn acquire_present_lease(
        &mut self,
        reader_presentation: PresentationId,
    ) -> Result<
        (
            ReaderLeaseToken,
            &LinuxNativeBacking,
            FrameSurfaceDescriptor,
        ),
        SurfaceBridgeError,
    > {
        let (token, _transport, desc) =
            self.coordinator.acquire_latest_lease(reader_presentation)?;
        let backing = self.slots[token.slot_id]
            .as_ref()
            .ok_or_else(|| SurfaceBridgeError::NativeGpu("leased Linux backing missing".into()))?;
        Ok((token, backing, desc))
    }

    /// Release a GPU completion lease so its `DMA-BUF`/`memfd` slot can be recycled.
    pub fn complete_present_lease(
        &mut self,
        token: ReaderLeaseToken,
    ) -> Result<(), SurfaceBridgeError> {
        self.coordinator.release_lease(token)
    }
}
