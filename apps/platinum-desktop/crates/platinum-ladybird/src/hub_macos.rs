//! Direct macOS Mach-port IPC client for Ladybird `2026.49.1` `ladybird-hub`
//! (`Services/Hub/HubServer.ipc` + `Services/Hub/HubClient.ipc`).
//!
//! Spawns `/Applications/Ladybird.app/Contents/MacOS/ladybird-hub` with
//! `--temporary-profile --ui-mach-server <name> --ui-pid <pid>`, completes
//! Ladybird's Mach bootstrap handshake, receives live cross-process `IOSurface`
//! Mach ports from `HubClient::view_install_backing_stores` /
//! `HubClient::view_present_backing_store`, imports them with **0 CPU copies
//! and 0 GPU copies** via [`IosurfaceBacking::from_mach_port`], and sends
//! `HubServer::release_backing_store` back once GPU sampling completes.

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::surface::SurfaceBridgeError;
use crate::surface_macos::IosurfaceBacking;

type PortName = u32;
type KernReturn = i32;

const MACH_PORT_NULL: PortName = 0;
const MACH_PORT_DEAD: PortName = !0;
const KERN_SUCCESS: KernReturn = 0;

const MACH_PORT_RIGHT_RECEIVE: u32 = 1;
const MACH_PORT_LIMITS_INFO: i32 = 1;
const MACH_PORT_LIMITS_INFO_COUNT: u32 = 1;
const MACH_PORT_QLIMIT_MAX: i32 = 1024;

const MACH_MSG_TYPE_MOVE_RECEIVE: u32 = 16;
const MACH_MSG_TYPE_MOVE_SEND: u32 = 17;
const MACH_MSG_TYPE_MOVE_SEND_ONCE: u32 = 18;
const MACH_MSG_TYPE_COPY_SEND: u32 = 19;
const MACH_MSG_TYPE_MAKE_SEND: u32 = 20;

const MACH_MSGH_BITS_COMPLEX: u32 = 0x8000_0000;
const MACH_MSG_PORT_DESCRIPTOR: u8 = 0;
const MACH_MSG_OOL_DESCRIPTOR: u8 = 1;
const MACH_MSG_VIRTUAL_COPY: u8 = 1;

const MACH_SEND_MSG: i32 = 0x1;
const MACH_RCV_MSG: i32 = 0x2;
const MACH_RCV_LARGE: i32 = 0x4;
const MACH_SEND_TIMEOUT: i32 = 0x10;
const MACH_RCV_TIMEOUT: i32 = 0x100;
const MACH_RCV_TRAILER_AUDIT: i32 = 3;

const MACH_MSG_SUCCESS: KernReturn = 0;
const MACH_RCV_TIMED_OUT: KernReturn = 0x1000_4003;
const MACH_RCV_TOO_LARGE: KernReturn = 0x1000_4004;

const SELF_TASK_NAME_PORT_MESSAGE_ID: i32 = 0x1234_CAFE;
const IPC_DATA_MESSAGE_ID: i32 = 0x4950_C001;
const IPC_INLINE_DATA_MESSAGE_ID: i32 = 0x4950_C002;
const IPC_CHANNEL_PORTS_MESSAGE_ID: i32 = 0x4950_C002;

const HEADER_SIZE: usize = 24;
const BODY_SIZE: usize = 4;
const PORT_DESCRIPTOR_SIZE: usize = 12;
const OOL_DESCRIPTOR_SIZE: usize = 16;
const INLINE_PAYLOAD_HEADER_SIZE: usize = 4;
const INLINE_MESSAGE_MAX_SIZE: usize = 4096;
const MAX_IPC_FRAME_BYTES: usize = 32 * 1024 * 1024;
const MAX_BACKING_STORES_PER_MESSAGE: u32 = 64;
const BOOTSTRAP_REQUEST_SIZE: usize = HEADER_SIZE + BODY_SIZE + PORT_DESCRIPTOR_SIZE;
const AUDIT_TRAILER_SIZE: usize = 52;
const TRAILER_SIZE: usize = 8;

/// Ladybird `2026.49.1` endpoint magics (`AK::string_hash`).
pub const HUB_SERVER_MAGIC: u32 = 0x2518_CCC4;
pub const HUB_CLIENT_MAGIC: u32 = 0x6578_21BC;

/// Ladybird `2026.49.1` `HubServer.ipc` message IDs.
const MSG_HUB_SERVER_INITIALIZE: i32 = 1;
const MSG_HUB_SERVER_INITIALIZE_RESPONSE: i32 = 2;
const MSG_HUB_SERVER_CREATE_VIEW: i32 = 3;
const MSG_HUB_SERVER_CREATE_VIEW_RESPONSE: i32 = 4;
const MSG_HUB_SERVER_UI_DID_START: i32 = 7;
const MSG_HUB_SERVER_VIEW_REQUEST_SELECTED_TEXT: i32 = 83;
const MSG_HUB_SERVER_VIEW_SET_VIEWPORT: i32 = 133;
const MSG_HUB_SERVER_RELEASE_BACKING_STORE: i32 = 137;
const MSG_HUB_SERVER_VIEW_ENQUEUE_KEY_EVENT: i32 = 138;
const MSG_HUB_SERVER_VIEW_ENQUEUE_MOUSE_EVENT: i32 = 139;
const MSG_HUB_SERVER_VIEW_LOAD: i32 = 142;
const MSG_HUB_SERVER_VIEW_LOAD_HTML: i32 = 143;
const MSG_HUB_SERVER_VIEW_SET_SYSTEM_VISIBILITY_STATE: i32 = 147;
const MSG_HUB_SERVER_VIEW_SET_HOSTS_REMOTE_LAYER: i32 = 151;
const MSG_HUB_SERVER_VIEW_SET_HAS_SYSTEM_FOCUS: i32 = 157;
const MSG_HUB_SERVER_VIEW_RELOAD: i32 = 161;
const MSG_HUB_SERVER_VIEW_SELECT_ALL: i32 = 167;
const MSG_HUB_SERVER_VIEW_REQUEST_ACCESSIBILITY_TREE: i32 = 182;
const MSG_HUB_SERVER_VIEW_PERFORM_ACCESSIBILITY_ACTION: i32 = 183;
const MSG_HUB_SERVER_VIEW_SET_MARKED_TEXT_FROM_INPUT_METHOD: i32 = 195;
const MSG_HUB_SERVER_VIEW_COMMIT_TEXT_FROM_INPUT_METHOD: i32 = 196;
const MSG_HUB_SERVER_VIEW_REQUEST_CLOSE: i32 = 199;

/// Ladybird `2026.49.1` `HubClient.ipc` message IDs.
const MSG_HUB_CLIENT_VIEW_SELECTED_TEXT: i32 = 5;
const MSG_HUB_CLIENT_VIEW_INSTALL_BACKING_STORES: i32 = 96;
const MSG_HUB_CLIENT_VIEW_ADD_BACKING_STORES: i32 = 97;
const MSG_HUB_CLIENT_VIEW_RETIRE_BACKING_STORES: i32 = 98;
const MSG_HUB_CLIENT_VIEW_PRESENT_BACKING_STORE: i32 = 99;
const MSG_HUB_CLIENT_VIEW_LOAD_START: i32 = 114;
const MSG_HUB_CLIENT_VIEW_LOAD_FINISH: i32 = 115;
const MSG_HUB_CLIENT_VIEW_CLOSE: i32 = 117;
const MSG_HUB_CLIENT_VIEW_TITLE_CHANGE: i32 = 121;
const MSG_HUB_CLIENT_VIEW_URL_CHANGE: i32 = 122;
const MSG_HUB_CLIENT_VIEW_LOADING_STATE_CHANGE: i32 = 123;
const MSG_HUB_CLIENT_VIEW_ACCESSIBILITY_TREE_RECEIVED: i32 = 140;
const MSG_HUB_CLIENT_VIEW_WEB_CONTENT_CRASHED: i32 = 160;

static NEXT_SERVICE_SEQ: AtomicU64 = AtomicU64::new(1);

unsafe extern "C" {
    static mach_task_self_: PortName;
    static bootstrap_port: PortName;

    fn mach_msg(
        message: *mut c_void,
        option: i32,
        send_size: u32,
        receive_size: u32,
        receive_name: PortName,
        timeout: u32,
        notify: PortName,
    ) -> KernReturn;
    fn mach_msg_destroy(message: *mut c_void);
    fn mach_port_allocate(task: PortName, right: u32, name: *mut PortName) -> KernReturn;
    fn mach_port_insert_right(
        task: PortName,
        name: PortName,
        right: PortName,
        right_type: u32,
    ) -> KernReturn;
    fn mach_port_deallocate(task: PortName, name: PortName) -> KernReturn;
    fn mach_port_mod_refs(task: PortName, name: PortName, right: u32, delta: i32) -> KernReturn;
    fn mach_port_set_attributes(
        task: PortName,
        name: PortName,
        flavor: i32,
        info: *mut i32,
        count: u32,
    ) -> KernReturn;
    fn vm_deallocate(task: PortName, address: usize, size: usize) -> KernReturn;
    fn mach_vm_read_overwrite(
        target_task: PortName,
        address: u64,
        size: u64,
        data: u64,
        outsize: *mut u64,
    ) -> KernReturn;
    fn fileport_makefd(port: PortName) -> i32;
    fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, length: usize) -> i32;
    fn close(fd: i32) -> i32;
    fn bootstrap_register(
        bootstrap: PortName,
        service_name: *mut c_char,
        service_port: PortName,
    ) -> KernReturn;
}

fn task_self() -> PortName {
    // SAFETY: `mach_task_self_` is initialized by libSystem before `main`.
    unsafe { mach_task_self_ }
}

fn is_valid_port(port: PortName) -> bool {
    port != MACH_PORT_NULL && port != MACH_PORT_DEAD
}

fn msgh_bits(remote: u32, local: u32) -> u32 {
    remote | (local << 8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortRight {
    Send,
    Receive,
    SendOnce,
}

#[derive(Debug)]
struct OwnedMachPort {
    name: PortName,
    right: PortRight,
}

impl OwnedMachPort {
    fn allocate_receive() -> Result<Self, SurfaceBridgeError> {
        let mut name = MACH_PORT_NULL;
        // SAFETY: `name` is a valid writable output pointer.
        let kr = unsafe { mach_port_allocate(task_self(), MACH_PORT_RIGHT_RECEIVE, &raw mut name) };
        if kr != KERN_SUCCESS {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "mach_port_allocate failed: {kr}"
            )));
        }
        let mut limit = MACH_PORT_QLIMIT_MAX;
        // SAFETY: Raising queue limit on a valid newly allocated receive right.
        unsafe {
            mach_port_set_attributes(
                task_self(),
                name,
                MACH_PORT_LIMITS_INFO,
                &raw mut limit,
                MACH_PORT_LIMITS_INFO_COUNT,
            );
        }
        Ok(Self {
            name,
            right: PortRight::Receive,
        })
    }

    fn adopt(name: PortName, right: PortRight) -> Self {
        Self { name, right }
    }

    fn make_send(&self) -> Result<Self, SurfaceBridgeError> {
        debug_assert_eq!(self.right, PortRight::Receive);
        // SAFETY: Inserts a send right for our valid receive right.
        let kr = unsafe {
            mach_port_insert_right(task_self(), self.name, self.name, MACH_MSG_TYPE_MAKE_SEND)
        };
        if kr != KERN_SUCCESS {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "mach_port_insert_right failed: {kr}"
            )));
        }
        Ok(Self {
            name: self.name,
            right: PortRight::Send,
        })
    }

    fn name(&self) -> PortName {
        self.name
    }

    fn release(mut self) -> PortName {
        let n = self.name;
        self.name = MACH_PORT_NULL;
        n
    }
}

impl Drop for OwnedMachPort {
    fn drop(&mut self) {
        if !is_valid_port(self.name) {
            return;
        }
        // SAFETY: Drops the single Mach right owned by this wrapper.
        unsafe {
            match self.right {
                PortRight::Send | PortRight::SendOnce => {
                    mach_port_deallocate(task_self(), self.name);
                }
                PortRight::Receive => {
                    mach_port_mod_refs(task_self(), self.name, MACH_PORT_RIGHT_RECEIVE, -1);
                }
            }
        }
    }
}

fn write_u32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_ne_bytes());
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn write_header(buf: &mut [u8], bits: u32, size: usize, remote: PortName, id: i32) {
    write_u32(buf, 0, bits);
    write_u32(buf, 4, size as u32);
    write_u32(buf, 8, remote);
    write_u32(buf, 12, MACH_PORT_NULL);
    write_u32(buf, 16, MACH_PORT_NULL);
    write_u32(buf, 20, id as u32);
}

struct AlignedBuf {
    words: Vec<u64>,
}

impl AlignedBuf {
    fn new(size: usize) -> Self {
        Self {
            words: vec![0; size.div_ceil(8)],
        }
    }

    fn len_bytes(&self) -> usize {
        self.words.len() * 8
    }

    fn as_bytes(&self) -> &[u8] {
        // SAFETY: `u64` slice is initialized and safely reinterpretable as bytes.
        unsafe { self.words.align_to::<u8>().1 }
    }

    fn as_bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `u64` slice is initialized and safely reinterpretable as mutable bytes.
        unsafe { self.words.align_to_mut::<u8>().1 }
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.words.as_mut_ptr().cast()
    }
}

struct ReceivedMachFrame {
    payload: Vec<u8>,
    ports: Vec<OwnedMachPort>,
}

fn send_ipc_payload(dest: &OwnedMachPort, payload: &[u8]) -> Result<(), SurfaceBridgeError> {
    let inline_size =
        (HEADER_SIZE + INLINE_PAYLOAD_HEADER_SIZE + payload.len()).next_multiple_of(4);
    let inline = inline_size <= INLINE_MESSAGE_MAX_SIZE;
    let msg_size = if inline {
        inline_size
    } else {
        (HEADER_SIZE + BODY_SIZE + OOL_DESCRIPTOR_SIZE).next_multiple_of(4)
    };
    let mut buf = AlignedBuf::new(msg_size);
    {
        let bytes = buf.as_bytes_mut();
        bytes[..msg_size].fill(0);
        if inline {
            write_header(
                bytes,
                msgh_bits(MACH_MSG_TYPE_COPY_SEND, 0),
                msg_size,
                dest.name(),
                IPC_INLINE_DATA_MESSAGE_ID,
            );
            write_u32(bytes, HEADER_SIZE, payload.len() as u32);
            bytes[HEADER_SIZE + 4..HEADER_SIZE + 4 + payload.len()].copy_from_slice(payload);
        } else {
            write_header(
                bytes,
                msgh_bits(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX,
                msg_size,
                dest.name(),
                IPC_DATA_MESSAGE_ID,
            );
            write_u32(bytes, HEADER_SIZE, 1);
            let off = HEADER_SIZE + BODY_SIZE;
            bytes[off..off + 8].copy_from_slice(&(payload.as_ptr() as u64).to_ne_bytes());
            write_u32(
                bytes,
                off + 8,
                (u32::from(MACH_MSG_VIRTUAL_COPY) << 8)
                    | (u32::from(MACH_MSG_OOL_DESCRIPTOR) << 24),
            );
            write_u32(bytes, off + 12, payload.len() as u32);
        }
    }
    // SAFETY: `buf` holds a valid Mach message referencing `dest` and `payload` for the duration of `mach_msg`.
    let kr = unsafe {
        mach_msg(
            buf.as_mut_ptr(),
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            msg_size as u32,
            0,
            MACH_PORT_NULL,
            5_000,
            MACH_PORT_NULL,
        )
    };
    if kr != MACH_MSG_SUCCESS {
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "mach_msg send failed: 0x{kr:08x}"
        )));
    }
    Ok(())
}

fn decode_received_mach_frame(
    buf: &mut AlignedBuf,
    destroy_on_unconsumed: bool,
) -> Result<Option<ReceivedMachFrame>, SurfaceBridgeError> {
    let maybe_destroy = |b: &mut AlignedBuf| {
        if destroy_on_unconsumed {
            // SAFETY: Releases any kernel rights or OOL memory in an unconsumed received Mach message.
            unsafe { mach_msg_destroy(b.as_mut_ptr()) };
        }
    };

    let (bits, size, id) = {
        let bytes = buf.as_bytes();
        (
            read_u32(bytes, 0).unwrap_or(0),
            read_u32(bytes, 4).unwrap_or(0) as usize,
            read_u32(bytes, 20).unwrap_or(0) as i32,
        )
    };
    if size < HEADER_SIZE || size > buf.len_bytes() {
        maybe_destroy(buf);
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "malformed Mach message header size {size} (buf={})",
            buf.len_bytes()
        )));
    }
    if id != IPC_DATA_MESSAGE_ID && id != IPC_INLINE_DATA_MESSAGE_ID {
        // Skip kernel notifications / wakeups.
        maybe_destroy(buf);
        return Ok(None);
    }

    // Validate full descriptor layout BEFORE adopting any ports so `mach_msg_destroy`
    // can safely clean up the untouched message on malformed input (`RUST-004`).
    let is_complex = (bits & MACH_MSGH_BITS_COMPLEX) != 0;
    let mut port_count = 0usize;
    if is_complex {
        if size < HEADER_SIZE + BODY_SIZE {
            maybe_destroy(buf);
            return Err(SurfaceBridgeError::NativeGpu(
                "truncated complex Mach message body".into(),
            ));
        }
        let desc_count = read_u32(buf.as_bytes(), HEADER_SIZE).unwrap_or(0) as usize;
        if desc_count > (MAX_BACKING_STORES_PER_MESSAGE as usize) + 1 {
            maybe_destroy(buf);
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "Mach descriptor count {desc_count} exceeds maximum"
            )));
        }
        if id == IPC_DATA_MESSAGE_ID {
            if desc_count == 0 {
                maybe_destroy(buf);
                return Err(SurfaceBridgeError::NativeGpu(
                    "IPC_DATA_MESSAGE_ID complex frame missing OOL descriptor".into(),
                ));
            }
            port_count = desc_count - 1;
            let required =
                HEADER_SIZE + BODY_SIZE + port_count * PORT_DESCRIPTOR_SIZE + OOL_DESCRIPTOR_SIZE;
            if size < required {
                maybe_destroy(buf);
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "truncated OOL Mach message: size {size} < required {required}"
                )));
            }
        } else {
            port_count = desc_count;
            let required = HEADER_SIZE
                + BODY_SIZE
                + port_count * PORT_DESCRIPTOR_SIZE
                + INLINE_PAYLOAD_HEADER_SIZE;
            if size < required {
                maybe_destroy(buf);
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "truncated complex inline Mach message: size {size} < required {required}"
                )));
            }
        }

        let bytes = buf.as_bytes();
        let mut check_off = HEADER_SIZE + BODY_SIZE;
        for _ in 0..port_count {
            let desc_type = ((read_u32(bytes, check_off + 8).unwrap_or(0) >> 24) & 0xff) as u8;
            if desc_type != MACH_MSG_PORT_DESCRIPTOR {
                maybe_destroy(buf);
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "unexpected Mach descriptor type {desc_type} in port list"
                )));
            }
            check_off += PORT_DESCRIPTOR_SIZE;
        }
        if id == IPC_DATA_MESSAGE_ID {
            let desc_type = ((read_u32(bytes, check_off + 8).unwrap_or(0) >> 24) & 0xff) as u8;
            let ool_len = read_u32(bytes, check_off + 12).unwrap_or(0) as usize;
            if desc_type != MACH_MSG_OOL_DESCRIPTOR || ool_len > MAX_IPC_FRAME_BYTES {
                maybe_destroy(buf);
                return Err(SurfaceBridgeError::NativeGpu(format!(
                    "invalid OOL Mach descriptor (type={desc_type}, len={ool_len})"
                )));
            }
        }
    } else if id == IPC_DATA_MESSAGE_ID {
        maybe_destroy(buf);
        return Err(SurfaceBridgeError::NativeGpu(
            "IPC_DATA_MESSAGE_ID received without MACH_MSGH_BITS_COMPLEX".into(),
        ));
    } else if size < HEADER_SIZE + INLINE_PAYLOAD_HEADER_SIZE {
        maybe_destroy(buf);
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "truncated inline Mach message: size {size} < {}",
            HEADER_SIZE + INLINE_PAYLOAD_HEADER_SIZE
        )));
    }

    let bytes = buf.as_bytes_mut();
    // Reclaim any send / send-once right transferred in `msgh_remote_port`.
    let remote_port = read_u32(bytes, 8).unwrap_or(MACH_PORT_NULL);
    let remote_disp = bits & 0x1f;
    if is_valid_port(remote_port) {
        match remote_disp {
            MACH_MSG_TYPE_MOVE_SEND => {
                drop(OwnedMachPort::adopt(remote_port, PortRight::Send));
                write_u32(bytes, 8, MACH_PORT_NULL);
            }
            MACH_MSG_TYPE_MOVE_SEND_ONCE => {
                drop(OwnedMachPort::adopt(remote_port, PortRight::SendOnce));
                write_u32(bytes, 8, MACH_PORT_NULL);
            }
            _ => {}
        }
    }

    let mut ports = Vec::with_capacity(port_count);
    let mut off = HEADER_SIZE;
    let mut ool_region: Option<(usize, usize)> = None;
    if is_complex {
        off += BODY_SIZE;
        for _ in 0..port_count {
            let name = read_u32(bytes, off).unwrap_or(MACH_PORT_NULL);
            let desc_bits = read_u32(bytes, off + 8).unwrap_or(0);
            let disp = (desc_bits >> 16) & 0xff;
            let right = match disp {
                MACH_MSG_TYPE_MOVE_RECEIVE => PortRight::Receive,
                MACH_MSG_TYPE_MOVE_SEND_ONCE => PortRight::SendOnce,
                _ => PortRight::Send,
            };
            ports.push(OwnedMachPort::adopt(name, right));
            write_u32(bytes, off, MACH_PORT_NULL);
            off += PORT_DESCRIPTOR_SIZE;
        }
        if id == IPC_DATA_MESSAGE_ID {
            let addr =
                u64::from_ne_bytes(bytes[off..off + 8].try_into().unwrap_or_default()) as usize;
            let ool_len = read_u32(bytes, off + 12).unwrap_or(0) as usize;
            ool_region = Some((addr, ool_len));
        }
    }

    let payload = if let Some((addr, len)) = ool_region {
        if addr != 0 && len > 0 {
            // SAFETY: Kernel mapped `len` readable bytes at `addr` for this validated OOL descriptor.
            let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, len) };
            let copied = slice.to_vec();
            // SAFETY: Release kernel-mapped OOL region once copied into owned bytes.
            unsafe {
                vm_deallocate(task_self(), addr, len);
            }
            copied
        } else {
            Vec::new()
        }
    } else {
        let payload_len = read_u32(bytes, off).unwrap_or(0) as usize;
        off += INLINE_PAYLOAD_HEADER_SIZE;
        let avail = size.min(bytes.len()).saturating_sub(off);
        let take = payload_len.min(avail);
        bytes[off..off + take].to_vec()
    };

    Ok(Some(ReceivedMachFrame { payload, ports }))
}

fn recv_ipc_frame(
    recv_port: &OwnedMachPort,
    timeout_ms: u32,
) -> Result<Option<ReceivedMachFrame>, SurfaceBridgeError> {
    let mut cap = 65_536usize;
    loop {
        let mut buf = AlignedBuf::new(cap);
        // SAFETY: `buf` is aligned for `mach_msg_header_t` and has `cap` writable bytes.
        let kr = unsafe {
            mach_msg(
                buf.as_mut_ptr(),
                MACH_RCV_MSG | MACH_RCV_LARGE | MACH_RCV_TIMEOUT,
                0,
                u32::try_from(buf.len_bytes()).unwrap_or(u32::MAX),
                recv_port.name(),
                timeout_ms,
                MACH_PORT_NULL,
            )
        };
        if kr == MACH_RCV_TIMED_OUT {
            return Ok(None);
        }
        if kr == MACH_RCV_TOO_LARGE {
            let msg_len = read_u32(buf.as_bytes(), 4).unwrap_or(0) as usize;
            let needed = msg_len
                .checked_add(TRAILER_SIZE + 64)
                .filter(|&n| n <= MAX_IPC_FRAME_BYTES)
                .ok_or_else(|| {
                    SurfaceBridgeError::NativeGpu(format!(
                        "incoming Mach message size {msg_len} exceeds {MAX_IPC_FRAME_BYTES} byte limit"
                    ))
                })?;
            cap = needed.max(cap.saturating_mul(2)).min(MAX_IPC_FRAME_BYTES);
            continue;
        }
        if kr != MACH_MSG_SUCCESS {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "mach_msg receive failed: 0x{kr:08x}"
            )));
        }

        return decode_received_mach_frame(&mut buf, true);
    }
}

/// Simple Ladybird `LibIPC` little-endian binary writer.
struct IpcWriter {
    bytes: Vec<u8>,
}

impl IpcWriter {
    fn new(magic: u32, msg_id: i32) -> Self {
        let mut w = Self {
            bytes: Vec::with_capacity(64),
        };
        w.u32(magic);
        w.i32(msg_id);
        w
    }

    fn u8(&mut self, v: u8) {
        self.bytes.push(v);
    }

    fn bool(&mut self, v: bool) {
        self.bytes.push(u8::from(v));
    }

    fn i32(&mut self, v: i32) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    fn i64(&mut self, v: i64) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    fn f64(&mut self, v: f64) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    fn byte_string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.bytes.extend_from_slice(s.as_bytes());
    }

    fn utf16_string(&mut self, s: &str) {
        if s.is_ascii() {
            self.bool(true); // has_latin1_storage
            self.u32(s.len() as u32);
            self.bytes.extend_from_slice(s.as_bytes());
        } else {
            let units: Vec<u16> = s.encode_utf16().collect();
            self.bool(false); // UTF-16 code units
            self.u32(units.len() as u32);
            for unit in units {
                self.bytes.extend_from_slice(&unit.to_ne_bytes());
            }
        }
    }

    fn http_url(&mut self, url: &str) {
        self.byte_string(url);
        self.bool(false); // Optional<URL::BlobURLEntry> = None
    }
}

struct IpcReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> IpcReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_exact(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.read_exact(1)?[0])
    }

    fn bool(&mut self) -> Option<bool> {
        Some(self.u8()? != 0)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_ne_bytes(self.read_exact(4)?.try_into().ok()?))
    }

    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_ne_bytes(self.read_exact(4)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_ne_bytes(self.read_exact(8)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_ne_bytes(self.read_exact(8)?.try_into().ok()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_ne_bytes(self.read_exact(8)?.try_into().ok()?))
    }

    fn byte_string(&mut self) -> Option<String> {
        let len = self.u32()? as usize;
        if len > MAX_IPC_FRAME_BYTES {
            return None;
        }
        let raw = self.read_exact(len)?;
        Some(String::from_utf8_lossy(raw).into_owned())
    }

    fn utf16_string(&mut self) -> Option<String> {
        let latin1 = self.bool()?;
        let units = self.u32()? as usize;
        if units > MAX_IPC_FRAME_BYTES / 2 {
            return None;
        }
        if latin1 {
            let raw = self.read_exact(units)?;
            Some(raw.iter().map(|&b| char::from(b)).collect())
        } else {
            let raw = self.read_exact(units.checked_mul(2)?)?;
            let u16s: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_ne_bytes)
                .collect();
            Some(String::from_utf16_lossy(&u16s))
        }
    }
}

/// Shared Mach send channel for `HubServer` IPC calls, tracking exact backing-store
/// release telemetry and preventing sends after shutdown/drop.
struct HubSendChannel {
    send_lock: Mutex<()>,
    remote_send: OwnedMachPort,
    alive: AtomicBool,
    releases_sent: AtomicU64,
    duplicate_releases_suppressed: AtomicU64,
}

// SAFETY: Mach send-right port names are process-wide kernel handles and writes
// are serialized through `send_lock`.
unsafe impl Send for HubSendChannel {}
unsafe impl Sync for HubSendChannel {}

impl HubSendChannel {
    fn new(remote_send: OwnedMachPort) -> Self {
        Self {
            send_lock: Mutex::new(()),
            remote_send,
            alive: AtomicBool::new(true),
            releases_sent: AtomicU64::new(0),
            duplicate_releases_suppressed: AtomicU64::new(0),
        }
    }

    fn send_payload(&self, bytes: &[u8]) -> Result<(), SurfaceBridgeError> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(SurfaceBridgeError::NativeGpu(
                "ladybird-hub Mach send channel is closed".into(),
            ));
        }
        let _guard = self.send_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.alive.load(Ordering::Acquire) {
            return Err(SurfaceBridgeError::NativeGpu(
                "ladybird-hub Mach send channel is closed".into(),
            ));
        }
        send_ipc_payload(&self.remote_send, bytes)
    }

    fn send_release_backing_store(&self, page_id: u64, bitmap_id: i32) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_RELEASE_BACKING_STORE);
        req.u64(page_id);
        req.i32(bitmap_id);
        if self.send_payload(&req.bytes).is_ok() {
            self.releases_sent.fetch_add(1, Ordering::AcqRel);
            true
        } else {
            false
        }
    }

    fn mark_closed(&self) {
        self.alive.store(false, Ordering::Release);
    }
}

/// RAII exactly-once lease guard for a presented `ladybird-hub` backing store.
///
/// Guarantees `HubServer::release_backing_store(page_id, bitmap_id)` fires **at most once**
/// across normal GPU completion, multi-reader release, frame discard/superseding, resize
/// eviction, errors, and drop — preventing both backing-store leaks and duplicate releases.
pub struct HubBackingStoreLease {
    channel: Arc<HubSendChannel>,
    pub view_id: u64,
    pub page_id: u64,
    pub bitmap_id: i32,
    released: AtomicBool,
}

impl HubBackingStoreLease {
    fn new(channel: Arc<HubSendChannel>, view_id: u64, page_id: u64, bitmap_id: i32) -> Self {
        Self {
            channel,
            view_id,
            page_id,
            bitmap_id,
            released: AtomicBool::new(false),
        }
    }

    /// Release this backing store back to `ladybird-hub` at most once.
    /// Returns `true` on the first release and `false` on any subsequent duplicate call.
    pub fn release_once(&self) -> bool {
        if self
            .released
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.channel
                .duplicate_releases_suppressed
                .fetch_add(1, Ordering::AcqRel);
            return false;
        }
        self.channel
            .send_release_backing_store(self.page_id, self.bitmap_id)
    }

    /// Whether this lease has already been released.
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.released.load(Ordering::Acquire)
    }
}

impl Drop for HubBackingStoreLease {
    fn drop(&mut self) {
        if !self.released.swap(true, Ordering::AcqRel) {
            let _ = self
                .channel
                .send_release_backing_store(self.page_id, self.bitmap_id);
        }
    }
}

/// Snapshot of backing-store release accounting from [`LadybirdHubClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HubReleaseStats {
    pub releases_sent: u64,
    pub duplicate_releases_suppressed: u64,
    pub installed_backing_stores: usize,
}

/// Mouse button flags matching Ladybird `Web::UIEvents::MouseButton` (`2026.49.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HubMouseButton {
    None = 0,
    Primary = 1,
    Secondary = 2,
    Middle = 4,
}

/// Mouse/wheel event kinds matching Ladybird `Web::MouseEvent::Type` (`2026.49.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HubMouseEventKind {
    Down = 0,
    Up = 1,
    Move = 2,
    Leave = 3,
    Cancel = 4,
    Wheel = 5,
}

/// Keyboard event kinds matching Ladybird `Web::KeyEvent::Type` (`2026.49.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HubKeyEventKind {
    Down = 0,
    Up = 1,
}

/// Decoded accessibility tree node from `HubClient::view_accessibility_tree_received` (`2026.49.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubAccessibilityNode {
    pub node_id: i64,
    pub parent_id: i64,
    pub child_ids: Vec<i64>,
    pub role: String,
    pub name: String,
    /// Viewport-resolved bounds `(x, y, width, height)`.
    pub bounds_px: (i32, i32, i32, i32),
    pub is_focused: bool,
    pub is_disabled: bool,
    pub is_editable: bool,
    pub value: Option<String>,
}

/// Live navigation/title/crash metadata tracked per `ladybird-hub` view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubViewMetadata {
    pub url: String,
    pub title: String,
    pub is_loading: bool,
    pub load_count: u64,
    pub web_content_crashed: bool,
}

/// Live zero-copy backing frame presented directly by `ladybird-hub`.
pub struct PresentedHubFrame {
    pub view_id: u64,
    pub page_id: u64,
    pub bitmap_id: i32,
    pub width: u32,
    pub height: u32,
    pub device_pixel_ratio: f64,
    pub iosurface_id: u32,
    pub backing: IosurfaceBacking,
    /// RAII exactly-once producer release guard; drop or transfer to [`crate::MetalIosurfaceBridge`]
    /// so `release_backing_store` fires strictly once after final GPU reader completion.
    pub release_lease: HubBackingStoreLease,
}

impl PresentedHubFrame {
    /// Split into `(backing, release_lease)` for handoff into [`crate::MetalIosurfaceBridge`].
    #[must_use]
    pub fn into_parts(self) -> (IosurfaceBacking, HubBackingStoreLease) {
        (self.backing, self.release_lease)
    }

    /// Explicitly release this frame's backing store at most once.
    pub fn release_once(&self) -> bool {
        self.release_lease.release_once()
    }
}

/// Direct Mach-port client talking to `/Applications/Ladybird.app/Contents/MacOS/ladybird-hub`.
pub struct LadybirdHubClient {
    child: Child,
    _bootstrap_recv: OwnedMachPort,
    local_recv: OwnedMachPort,
    send_channel: Arc<HubSendChannel>,
    view_pages: BTreeMap<u64, u64>,
    backing_stores: BTreeMap<(u64, i32), IosurfaceBacking>,
    view_meta: BTreeMap<u64, HubViewMetadata>,
    pending_frames: BTreeMap<u64, PresentedHubFrame>,
    pending_selected_texts: BTreeMap<(u64, u64), String>,
    latest_ax_trees: BTreeMap<u64, (u64, Vec<HubAccessibilityNode>)>,
    next_request_id: u64,
}

impl LadybirdHubClient {
    /// Locate the installed macOS `ladybird-hub` executable.
    #[must_use]
    pub fn default_hub_path() -> PathBuf {
        PathBuf::from("/Applications/Ladybird.app/Contents/MacOS/ladybird-hub")
    }

    /// Spawn `ladybird-hub` and establish a live bidirectional Mach-port IPC channel.
    pub fn spawn(hub_path: Option<&Path>, timeout: Duration) -> Result<Self, SurfaceBridgeError> {
        let binary = hub_path
            .map(Path::to_path_buf)
            .unwrap_or_else(Self::default_hub_path);
        if !binary.exists() {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "ladybird-hub not found at {}",
                binary.display()
            )));
        }

        let bootstrap_recv = OwnedMachPort::allocate_receive()?;
        let pid = std::process::id();
        let seq = NEXT_SERVICE_SEQ.fetch_add(1, Ordering::Relaxed);
        let service_name = format!("org.platinum.ladybird-hub.{pid}.{seq}");
        let c_name = CString::new(service_name.as_str()).map_err(|_| {
            SurfaceBridgeError::NativeGpu("invalid Mach bootstrap service name".into())
        })?;
        // SAFETY: Registers `bootstrap_recv` under a unique NUL-terminated service name.
        let kr = unsafe {
            bootstrap_register(
                bootstrap_port,
                c_name.as_ptr().cast_mut(),
                bootstrap_recv.name(),
            )
        };
        if kr != KERN_SUCCESS {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "bootstrap_register({service_name}) failed: 0x{kr:08x}"
            )));
        }

        let mut child = Command::new(&binary)
            .arg("--temporary-profile")
            .arg("--disable-sql-database")
            .arg("--disable-content-blocker")
            .arg(format!("--ui-mach-server={service_name}"))
            .arg(format!("--ui-pid={pid}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                SurfaceBridgeError::NativeGpu(format!("failed to spawn {}: {e}", binary.display()))
            })?;

        // Wait for ladybird-hub's Mach bootstrap request and answer with a paired transport.
        let (local_recv, remote_send) =
            match accept_bootstrap_handshake(&bootstrap_recv, &mut child, timeout) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            };

        let mut client = Self {
            child,
            _bootstrap_recv: bootstrap_recv,
            local_recv,
            send_channel: Arc::new(HubSendChannel::new(remote_send)),
            view_pages: BTreeMap::new(),
            backing_stores: BTreeMap::new(),
            view_meta: BTreeMap::new(),
            pending_frames: BTreeMap::new(),
            pending_selected_texts: BTreeMap::new(),
            latest_ax_trees: BTreeMap::new(),
            next_request_id: 1,
        };
        client.initialize(timeout)?;
        Ok(client)
    }

    /// Child process ID of `ladybird-hub`.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Inspect backing-store release accounting (sent releases, suppressed duplicates, pool size).
    #[must_use]
    pub fn release_stats(&self) -> HubReleaseStats {
        HubReleaseStats {
            releases_sent: self.send_channel.releases_sent.load(Ordering::Acquire),
            duplicate_releases_suppressed: self
                .send_channel
                .duplicate_releases_suppressed
                .load(Ordering::Acquire),
            installed_backing_stores: self.backing_stores.len(),
        }
    }

    fn ensure_child_alive(&mut self) -> Result<(), SurfaceBridgeError> {
        check_hub_child_alive(&mut self.child)
    }

    fn initialize(&mut self, timeout: Duration) -> Result<(), SurfaceBridgeError> {
        let req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_INITIALIZE);
        self.send_channel.send_payload(&req.bytes)?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            self.ensure_child_alive()?;
            if let Some(frame) = recv_ipc_frame(&self.local_recv, 100)? {
                let mut r = IpcReader::new(&frame.payload);
                if let (Some(magic), Some(msg_id)) = (r.u32(), r.i32())
                    && magic == HUB_SERVER_MAGIC
                    && msg_id == MSG_HUB_SERVER_INITIALIZE_RESPONSE
                {
                    let started = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_UI_DID_START);
                    self.send_channel.send_payload(&started.bytes)?;
                    return Ok(());
                }
            }
        }
        Err(SurfaceBridgeError::NativeGpu(
            "timed out waiting for HubServer::InitializeResponse".into(),
        ))
    }

    /// Create a live browser view inside `ladybird-hub` configured for direct
    /// `IOSurface` backing-store delivery (not a Cocoa remote layer).
    pub fn create_view(
        &mut self,
        width: u32,
        height: u32,
        device_pixel_ratio: f64,
        timeout: Duration,
    ) -> Result<u64, SurfaceBridgeError> {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_CREATE_VIEW);
        // Hub::NewViewRequest:
        req.u8(0); // is_private = No
        req.f64(device_pixel_ratio);
        req.f64(60.0); // maximum_frames_per_second
        req.bool(false); // display_id = None
        req.bool(false); // screen_shows_high_dynamic_range
        req.bool(false); // system_theme = invalid AnonymousBuffer (uses default)
        req.bool(false); // screen_rects = None
        req.bool(false); // owner_view_id = None
        req.bool(true); // websites_prefer_dark
        req.bool(true); // is_tab
        self.send_channel.send_payload(&req.bytes)?;

        let deadline = Instant::now() + timeout;
        let mut view_id = None;
        while Instant::now() < deadline {
            self.ensure_child_alive()?;
            if let Some(frame) = recv_ipc_frame(&self.local_recv, 100)? {
                let mut r = IpcReader::new(&frame.payload);
                if let (Some(magic), Some(msg_id)) = (r.u32(), r.i32()) {
                    if magic == HUB_SERVER_MAGIC && msg_id == MSG_HUB_SERVER_CREATE_VIEW_RESPONSE {
                        view_id = r.u64();
                        break;
                    }
                    self.handle_client_message(magic, msg_id, &frame.payload, frame.ports)?;
                }
            }
        }
        let view_id = view_id.ok_or_else(|| {
            SurfaceBridgeError::NativeGpu(
                "timed out waiting for HubServer::CreateViewResponse".into(),
            )
        })?;

        // Request direct IOSurface backing stores (no CAContext remote layer) and visible state.
        let mut no_remote =
            IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_SET_HOSTS_REMOTE_LAYER);
        no_remote.u64(view_id);
        no_remote.bool(false);
        self.send_channel.send_payload(&no_remote.bytes)?;

        let mut vis = IpcWriter::new(
            HUB_SERVER_MAGIC,
            MSG_HUB_SERVER_VIEW_SET_SYSTEM_VISIBILITY_STATE,
        );
        vis.u64(view_id);
        vis.u8(0); // DocumentVisibilityState::Visible
        self.send_channel.send_payload(&vis.bytes)?;

        self.set_viewport(view_id, width, height, device_pixel_ratio)?;
        Ok(view_id)
    }

    /// Resize the viewport of `view_id`.
    pub fn set_viewport(
        &self,
        view_id: u64,
        width: u32,
        height: u32,
        device_pixel_ratio: f64,
    ) -> Result<(), SurfaceBridgeError> {
        let mut vp = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_SET_VIEWPORT);
        vp.u64(view_id);
        vp.i32(width as i32);
        vp.i32(height as i32);
        vp.f64(device_pixel_ratio);
        self.send_channel.send_payload(&vp.bytes)
    }

    /// Load an HTML document directly into `view_id`.
    pub fn load_html(&self, view_id: u64, html: &str) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_LOAD_HTML);
        req.u64(view_id);
        req.byte_string(html);
        self.send_channel.send_payload(&req.bytes)
    }

    /// Explicitly release a backing store back to `ladybird-hub` (prefer [`HubBackingStoreLease`]
    /// on [`PresentedHubFrame`] so release is guaranteed once-only across drop/error paths).
    pub fn release_backing_store(
        &self,
        page_id: u64,
        bitmap_id: i32,
    ) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_RELEASE_BACKING_STORE);
        req.u64(page_id);
        req.i32(bitmap_id);
        self.send_channel.send_payload(&req.bytes)?;
        self.send_channel
            .releases_sent
            .fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    fn build_presented_frame(
        &self,
        view_id: u64,
        page_id: u64,
        bitmap_id: i32,
        width: u32,
        height: u32,
        device_pixel_ratio: f64,
    ) -> Option<PresentedHubFrame> {
        // Retain (CFRetain, 0 copies) from the persistent per-page backing-store pool so
        // `bitmap_id` remains valid when `ladybird-hub` reuses the same store after release!
        let backing = self.backing_stores.get(&(page_id, bitmap_id))?.clone();
        let release_lease =
            HubBackingStoreLease::new(self.send_channel.clone(), view_id, page_id, bitmap_id);
        Some(PresentedHubFrame {
            view_id,
            page_id,
            bitmap_id,
            width,
            height,
            device_pixel_ratio,
            iosurface_id: backing.iosurface_id,
            backing,
            release_lease,
        })
    }

    /// Wait until `ladybird-hub` installs a zero-copy `IOSurface` Mach port AND
    /// presents a rendered frame for `view_id`.
    ///
    /// - Superseded pre-load frames and unowned other-view frames are immediately
    ///   released once back to `ladybird-hub` so backing stores never leak or stall.
    /// - When `wait_for_load_finish` is `true`, waits for `VIEW_LOAD_FINISH` AND
    ///   coalesces any immediately following post-load frame so an in-flight pre-load
    ///   compositor frame (e.g. initial `about:blank` crossing the Mach port 1ms after
    ///   `VIEW_LOAD_FINISH`) is superseded cleanly instead of returned prematurely.
    /// - The installed backing-store map retains each `IOSurface` until Ladybird
    ///   retires it, supporting safe `bitmap_id` reuse across changing live frames.
    pub fn recv_next_presented_frame(
        &mut self,
        target_view_id: u64,
        wait_for_load_finish: bool,
        timeout: Duration,
    ) -> Result<PresentedHubFrame, SurfaceBridgeError> {
        /// Grace period after `VIEW_LOAD_FINISH` before falling back to a pre-load frame
        /// (handles static pages whose paint genuinely landed before `VIEW_LOAD_FINISH`
        /// without prematurely returning blank pre-load frames under CPU load).
        const POST_LOAD_PENDING_GRACE: Duration = Duration::from_millis(750);
        /// Brief post-load settle window after the first post-load frame so an in-flight
        /// pre-load compositor frame (e.g. `about:blank`) that finishes rasterizing right
        /// after `VIEW_LOAD_FINISH` is superseded by the newly loaded document's paint.
        const POST_LOAD_COALESCE_WINDOW: Duration = Duration::from_millis(300);

        let deadline = Instant::now() + timeout;
        if !wait_for_load_finish && let Some(queued) = self.pending_frames.remove(&target_view_id) {
            return Ok(queued);
        }
        let mut saw_load_finish = !wait_for_load_finish;
        let mut load_finish_at: Option<Instant> = None;
        let mut latest_pending: Option<PresentedHubFrame> =
            self.pending_frames.remove(&target_view_id);
        let mut first_post_load_at: Option<Instant> = None;
        let mut latest_post_load: Option<PresentedHubFrame> = None;

        while Instant::now() < deadline {
            self.ensure_child_alive()?;
            let now = Instant::now();
            let poll_ms = if let Some(first_at) = first_post_load_at
                && latest_post_load.is_some()
            {
                let settle_deadline = (first_at + POST_LOAD_COALESCE_WINDOW).min(deadline);
                if now >= settle_deadline {
                    if let Some(presented) = latest_post_load.take() {
                        return Ok(presented);
                    }
                    break;
                }
                settle_deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, 50) as u32
            } else if saw_load_finish
                && let Some(finished_at) = load_finish_at
                && latest_pending.is_some()
            {
                let grace_deadline = (finished_at + POST_LOAD_PENDING_GRACE).min(deadline);
                if now >= grace_deadline {
                    if let Some(presented) = latest_pending.take() {
                        return Ok(presented);
                    }
                    break;
                }
                grace_deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, 100) as u32
            } else {
                deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, 100) as u32
            };

            if let Some(frame) = recv_ipc_frame(&self.local_recv, poll_ms)? {
                let mut r = IpcReader::new(&frame.payload);
                let Some(magic) = r.u32() else {
                    continue;
                };
                let Some(msg_id) = r.i32() else {
                    continue;
                };
                if magic == HUB_CLIENT_MAGIC && msg_id == MSG_HUB_CLIENT_VIEW_LOAD_FINISH {
                    let vid = r.u64();
                    self.handle_client_message(magic, msg_id, &frame.payload, frame.ports)?;
                    if vid == Some(target_view_id) {
                        saw_load_finish = true;
                        load_finish_at = Some(Instant::now());
                    }
                    continue;
                }
                if magic == HUB_CLIENT_MAGIC && msg_id == MSG_HUB_CLIENT_VIEW_PRESENT_BACKING_STORE
                {
                    if let (
                        Some(vid),
                        Some(page_id),
                        Some(bitmap_id),
                        Some(w),
                        Some(h),
                        Some(dpr),
                    ) = (r.u64(), r.u64(), r.i32(), r.i32(), r.i32(), r.f64())
                    {
                        self.view_pages.insert(vid, page_id);
                        if vid != target_view_id || w <= 0 || h <= 0 {
                            // Unowned other-view or degenerate frame: release immediately so it never stalls!
                            let _ = self
                                .send_channel
                                .send_release_backing_store(page_id, bitmap_id);
                            continue;
                        }
                        if let Some(presented) = self
                            .build_presented_frame(vid, page_id, bitmap_id, w as u32, h as u32, dpr)
                        {
                            if !wait_for_load_finish {
                                return Ok(presented);
                            }
                            if saw_load_finish {
                                // Drop any superseded pre-load or earlier post-load frame (RAII lease releases once cleanly).
                                drop(latest_pending.take());
                                let first_at = *first_post_load_at.get_or_insert_with(Instant::now);
                                latest_post_load = Some(presented);
                                if Instant::now()
                                    >= (first_at + POST_LOAD_COALESCE_WINDOW).min(deadline)
                                    && let Some(settled) = latest_post_load.take()
                                {
                                    return Ok(settled);
                                }
                            } else {
                                // Replacing `latest_pending` automatically drops the older pre-load frame's
                                // RAII lease, releasing it cleanly once back to `ladybird-hub`!
                                latest_pending = Some(presented);
                            }
                        } else {
                            // Unknown/retired bitmap_id: release back so producer never hangs.
                            let _ = self
                                .send_channel
                                .send_release_backing_store(page_id, bitmap_id);
                        }
                    }
                    continue;
                }
                self.handle_client_message(magic, msg_id, &frame.payload, frame.ports)?;
            } else if let Some(first_at) = first_post_load_at
                && Instant::now() >= first_at + POST_LOAD_COALESCE_WINDOW
                && let Some(presented) = latest_post_load.take()
            {
                return Ok(presented);
            } else if saw_load_finish
                && let Some(finished_at) = load_finish_at
                && Instant::now() >= finished_at + POST_LOAD_PENDING_GRACE
                && let Some(presented) = latest_pending.take()
            {
                return Ok(presented);
            }
        }

        if let Some(presented) = latest_post_load.take() {
            return Ok(presented);
        }
        // Fall back to latest presented backing store if load_finish arrived after paint.
        if let Some(presented) = latest_pending.take() {
            return Ok(presented);
        }

        Err(SurfaceBridgeError::NativeGpu(format!(
            "timed out waiting for zero-copy IOSurface frame from ladybird-hub (stored={})",
            self.backing_stores.len()
        )))
    }

    fn handle_client_message(
        &mut self,
        magic: u32,
        msg_id: i32,
        payload: &[u8],
        ports: Vec<OwnedMachPort>,
    ) -> Result<(), SurfaceBridgeError> {
        if magic != HUB_CLIENT_MAGIC {
            return Ok(());
        }
        match msg_id {
            MSG_HUB_CLIENT_VIEW_INSTALL_BACKING_STORES => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32()); // header
                let Some(view_id) = r.u64() else {
                    return Ok(());
                };
                let Some(page_id) = r.u64() else {
                    return Ok(());
                };
                self.view_pages.insert(view_id, page_id);
                let ids = decode_backing_store_ids(&mut r)?;
                let _store_count = r.u32().unwrap_or(0);
                for (bid, port) in ids.into_iter().zip(ports) {
                    if is_valid_port(port.name()) {
                        let backing = IosurfaceBacking::from_mach_port(port.name())?;
                        self.backing_stores.insert((page_id, bid), backing);
                    }
                }
            }
            MSG_HUB_CLIENT_VIEW_ADD_BACKING_STORES => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                let Some(view_id) = r.u64() else {
                    return Ok(());
                };
                let ids = decode_backing_store_ids(&mut r)?;
                let Some(&page_id) = self.view_pages.get(&view_id) else {
                    return Ok(());
                };
                for (bid, port) in ids.into_iter().zip(ports) {
                    if is_valid_port(port.name()) {
                        let backing = IosurfaceBacking::from_mach_port(port.name())?;
                        self.backing_stores.insert((page_id, bid), backing);
                    }
                }
            }
            MSG_HUB_CLIENT_VIEW_RETIRE_BACKING_STORES => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                let view_id = r.u64();
                let target_page = view_id.and_then(|vid| self.view_pages.get(&vid).copied());
                let ids = decode_backing_store_ids(&mut r)?;
                for bid in ids {
                    if let Some(pid) = target_page {
                        self.backing_stores.remove(&(pid, bid));
                    } else {
                        self.backing_stores.retain(|(_, id), _| *id != bid);
                    }
                }
            }
            MSG_HUB_CLIENT_VIEW_PRESENT_BACKING_STORE => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let (Some(vid), Some(page_id), Some(bitmap_id), Some(w), Some(h), Some(dpr)) =
                    (r.u64(), r.u64(), r.i32(), r.i32(), r.i32(), r.f64())
                {
                    self.view_pages.insert(vid, page_id);
                    if w <= 0 || h <= 0 {
                        let _ = self
                            .send_channel
                            .send_release_backing_store(page_id, bitmap_id);
                    } else if let Some(presented) =
                        self.build_presented_frame(vid, page_id, bitmap_id, w as u32, h as u32, dpr)
                    {
                        // Replacing `pending_frames[vid]` automatically drops & releases any older unconsumed frame!
                        self.pending_frames.insert(vid, presented);
                    } else {
                        let _ = self
                            .send_channel
                            .send_release_backing_store(page_id, bitmap_id);
                    }
                }
            }
            MSG_HUB_CLIENT_VIEW_SELECTED_TEXT => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let (Some(vid), Some(req_id), Some(has_text)) = (r.u64(), r.u64(), r.bool()) {
                    let text = if has_text {
                        r.byte_string().unwrap_or_default()
                    } else {
                        String::new()
                    };
                    if self.pending_selected_texts.len() >= 64
                        && let Some(first_key) = self.pending_selected_texts.keys().next().copied()
                    {
                        self.pending_selected_texts.remove(&first_key);
                    }
                    self.pending_selected_texts.insert((vid, req_id), text);
                }
            }
            MSG_HUB_CLIENT_VIEW_LOAD_START => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let Some(vid) = r.u64() {
                    self.view_meta.entry(vid).or_default().is_loading = true;
                }
            }
            MSG_HUB_CLIENT_VIEW_LOAD_FINISH => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let Some(vid) = r.u64() {
                    let url = r.byte_string().unwrap_or_default();
                    let meta = self.view_meta.entry(vid).or_default();
                    meta.is_loading = false;
                    meta.load_count = meta.load_count.saturating_add(1);
                    if !url.is_empty() {
                        meta.url = url;
                    }
                }
            }
            MSG_HUB_CLIENT_VIEW_CLOSE => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let Some(vid) = r.u64() {
                    self.pending_frames.remove(&vid);
                    if let Some(pid) = self.view_pages.remove(&vid) {
                        self.backing_stores.retain(|(p, _), _| *p != pid);
                    }
                    self.latest_ax_trees.remove(&vid);
                    self.view_meta.remove(&vid);
                }
            }
            MSG_HUB_CLIENT_VIEW_TITLE_CHANGE => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let (Some(vid), Some(title)) = (r.u64(), r.utf16_string()) {
                    self.view_meta.entry(vid).or_default().title = title;
                }
            }
            MSG_HUB_CLIENT_VIEW_URL_CHANGE => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let (Some(vid), Some(url)) = (r.u64(), r.byte_string()) {
                    self.view_meta.entry(vid).or_default().url = url;
                }
            }
            MSG_HUB_CLIENT_VIEW_LOADING_STATE_CHANGE => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let (Some(vid), Some(loading)) = (r.u64(), r.bool()) {
                    self.view_meta.entry(vid).or_default().is_loading = loading;
                }
            }
            MSG_HUB_CLIENT_VIEW_ACCESSIBILITY_TREE_RECEIVED => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let (Some(vid), Some(seq), Some(valid)) = (r.u64(), r.u64(), r.bool())
                    && valid
                    && let Some(encoded_size) = r.u64()
                    && let Some(fileport) = ports.into_iter().next()
                    && let Ok(bytes) =
                        read_anonymous_buffer_from_fileport(fileport, encoded_size as usize)
                    && let Some(nodes) = decode_accessibility_tree(&bytes)
                {
                    self.latest_ax_trees.insert(vid, (seq, nodes));
                }
            }
            MSG_HUB_CLIENT_VIEW_WEB_CONTENT_CRASHED => {
                let mut r = IpcReader::new(payload);
                let _ = (r.u32(), r.i32());
                if let Some(vid) = r.u64() {
                    self.view_meta.entry(vid).or_default().web_content_crashed = true;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Gracefully ask `ladybird-hub` to close a view.
    pub fn close_view(&self, view_id: u64) {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_REQUEST_CLOSE);
        req.u64(view_id);
        let _ = self.send_channel.send_payload(&req.bytes);
    }

    /// Navigate `view_id` to an `http://` or `https://` URL on the unified zero-copy Hub path.
    pub fn load_url(&mut self, view_id: u64, url: &str) -> Result<(), SurfaceBridgeError> {
        if !platinum_core::browser::is_allowed_browser_http_url(url) {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "origin isolation refused URL `{url}`"
            )));
        }
        let meta = self.view_meta.entry(view_id).or_default();
        meta.is_loading = true;
        meta.web_content_crashed = false;
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_LOAD);
        req.u64(view_id);
        req.http_url(url);
        req.u8(0); // Web::Bindings::NavigationHistoryBehavior::Auto
        self.send_channel.send_payload(&req.bytes)
    }

    /// Reload `view_id` in place.
    pub fn reload_view(&self, view_id: u64, bypass_cache: bool) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_RELOAD);
        req.u64(view_id);
        req.u8(u8::from(bypass_cache));
        self.send_channel.send_payload(&req.bytes)
    }

    /// Update system focus state for `view_id`.
    pub fn set_system_focus(&self, view_id: u64, focused: bool) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_SET_HAS_SYSTEM_FOCUS);
        req.u64(view_id);
        req.bool(focused);
        self.send_channel.send_payload(&req.bytes)
    }

    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        id
    }

    /// Enqueue a native mouse or wheel event in device pixels (`Web::MouseEvent`).
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_mouse_event(
        &mut self,
        view_id: u64,
        kind: HubMouseEventKind,
        x_px: i32,
        y_px: i32,
        button: HubMouseButton,
        buttons: u8,
        modifiers: u32,
        wheel_delta_x: f64,
        wheel_delta_y: f64,
        click_count: i32,
    ) -> Result<u64, SurfaceBridgeError> {
        let input_id = self.alloc_request_id();
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_ENQUEUE_MOUSE_EVENT);
        req.u64(view_id);
        req.u64(input_id);
        // Web::MouseEvent (`InputEvent.ipc`):
        req.u8(kind as u8);
        req.i32(x_px);
        req.i32(y_px);
        req.i32(x_px); // screen_position.x
        req.i32(y_px); // screen_position.y
        req.u8(button as u8);
        req.u8(buttons);
        req.u32(modifiers);
        req.f64(wheel_delta_x);
        req.f64(wheel_delta_y);
        req.f64(wheel_delta_x * 3.0); // wheel_tick_120ths_x (Precise: 120 / 40 = 3.0)
        req.f64(wheel_delta_y * 3.0); // wheel_tick_120ths_y
        req.u8(1); // WheelDeltaPrecision::Precise
        req.u8(0); // ScrollGesturePhase::None
        req.i32(click_count);
        req.bool(false); // async_scroll_performed_default_action
        req.u64(input_id); // event.id
        req.bool(false); // scrollbar_dragged_by_compositor = None
        req.bool(false); // pointer_data.properties = None
        req.bool(false); // wheel_gesture_mark = None
        self.send_channel.send_payload(&req.bytes)?;
        Ok(input_id)
    }

    /// Click primary mouse button at `(x_px, y_px)` in device pixels.
    pub fn click_at(
        &mut self,
        view_id: u64,
        x_px: i32,
        y_px: i32,
    ) -> Result<(), SurfaceBridgeError> {
        self.set_system_focus(view_id, true)?;
        self.enqueue_mouse_event(
            view_id,
            HubMouseEventKind::Move,
            x_px,
            y_px,
            HubMouseButton::None,
            0,
            0,
            0.0,
            0.0,
            0,
        )?;
        self.enqueue_mouse_event(
            view_id,
            HubMouseEventKind::Down,
            x_px,
            y_px,
            HubMouseButton::Primary,
            HubMouseButton::Primary as u8,
            0,
            0.0,
            0.0,
            1,
        )?;
        self.enqueue_mouse_event(
            view_id,
            HubMouseEventKind::Up,
            x_px,
            y_px,
            HubMouseButton::Primary,
            0,
            0,
            0.0,
            0.0,
            1,
        )?;
        Ok(())
    }

    /// Scroll via precise wheel delta at `(x_px, y_px)` in device pixels.
    pub fn wheel_scroll_at(
        &mut self,
        view_id: u64,
        x_px: i32,
        y_px: i32,
        delta_x_px: f64,
        delta_y_px: f64,
    ) -> Result<u64, SurfaceBridgeError> {
        self.enqueue_mouse_event(
            view_id,
            HubMouseEventKind::Wheel,
            x_px,
            y_px,
            HubMouseButton::None,
            0,
            0,
            delta_x_px,
            delta_y_px,
            0,
        )
    }

    /// Enqueue a native keyboard event on `view_id` (`Web::KeyEvent`).
    pub fn enqueue_key_event(
        &mut self,
        view_id: u64,
        kind: HubKeyEventKind,
        key_code: u8,
        modifiers: u32,
        code_point: u32,
        should_insert_text: bool,
    ) -> Result<u64, SurfaceBridgeError> {
        let input_id = self.alloc_request_id();
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_ENQUEUE_KEY_EVENT);
        req.u64(view_id);
        req.u64(input_id);
        let mods = if kind == HubKeyEventKind::Down {
            modifiers | 0x80 // KeyModifier::Is_Press
        } else {
            modifiers
        };
        req.u8(kind as u8);
        req.u8(key_code);
        req.u32(mods);
        req.u32(code_point);
        req.bool(false); // repeat
        req.bool(should_insert_text);
        req.bool(false); // async_scroll_performed_default_action
        req.bool(false); // user_input_scroll_count_with_nothing_to_scroll = None
        req.u64(input_id); // event.id
        req.u32(0); // editing_commands = empty Vector
        req.bool(false); // native_editing_binding_resolved
        req.u8(key_code); // physical_key
        self.send_channel.send_payload(&req.bytes)?;
        Ok(input_id)
    }

    /// Update active IME marked/preedit composition text on `view_id`.
    pub fn set_marked_text_ime(&self, view_id: u64, text: &str) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(
            HUB_SERVER_MAGIC,
            MSG_HUB_SERVER_VIEW_SET_MARKED_TEXT_FROM_INPUT_METHOD,
        );
        req.u64(view_id);
        req.utf16_string(text);
        self.send_channel.send_payload(&req.bytes)
    }

    /// Commit finalized IME text into the focused element on `view_id`.
    pub fn commit_text_ime(&self, view_id: u64, text: &str) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(
            HUB_SERVER_MAGIC,
            MSG_HUB_SERVER_VIEW_COMMIT_TEXT_FROM_INPUT_METHOD,
        );
        req.u64(view_id);
        req.utf16_string(text);
        req.i32(0); // replacement_start
        req.i32(0); // replacement_length
        self.send_channel.send_payload(&req.bytes)
    }

    /// Select all page content on `view_id`.
    pub fn select_all(&self, view_id: u64) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_SELECT_ALL);
        req.u64(view_id);
        self.send_channel.send_payload(&req.bytes)
    }

    fn pump_once(&mut self, timeout_ms: u32) -> Result<bool, SurfaceBridgeError> {
        self.ensure_child_alive()?;
        let Some(frame) = recv_ipc_frame(&self.local_recv, timeout_ms)? else {
            return Ok(false);
        };
        let mut r = IpcReader::new(&frame.payload);
        if let (Some(magic), Some(msg_id)) = (r.u32(), r.i32()) {
            self.handle_client_message(magic, msg_id, &frame.payload, frame.ports)?;
        }
        Ok(true)
    }

    /// Request and await the active text selection from `view_id` (`Keep` provenance).
    pub fn request_selected_text(
        &mut self,
        view_id: u64,
        timeout: Duration,
    ) -> Result<String, SurfaceBridgeError> {
        let request_id = self.alloc_request_id();
        let mut req = IpcWriter::new(HUB_SERVER_MAGIC, MSG_HUB_SERVER_VIEW_REQUEST_SELECTED_TEXT);
        req.u64(view_id);
        req.u64(request_id);
        self.send_channel.send_payload(&req.bytes)?;

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(text) = self.pending_selected_texts.remove(&(view_id, request_id)) {
                return Ok(text);
            }
            let poll_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 50) as u32;
            let _ = self.pump_once(poll_ms)?;
        }
        if let Some(text) = self.pending_selected_texts.remove(&(view_id, request_id)) {
            return Ok(text);
        }
        Err(SurfaceBridgeError::NativeGpu(
            "timed out waiting for HubClient::view_selected_text".into(),
        ))
    }

    /// Request and decode the live accessibility tree for `view_id` via `fileport_makefd` SHM.
    pub fn request_accessibility_tree(
        &mut self,
        view_id: u64,
        timeout: Duration,
    ) -> Result<Vec<HubAccessibilityNode>, SurfaceBridgeError> {
        let prev_seq = self
            .latest_ax_trees
            .get(&view_id)
            .map_or(0, |(seq, _)| *seq);
        let mut req = IpcWriter::new(
            HUB_SERVER_MAGIC,
            MSG_HUB_SERVER_VIEW_REQUEST_ACCESSIBILITY_TREE,
        );
        req.u64(view_id);
        self.send_channel.send_payload(&req.bytes)?;

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some((seq, nodes)) = self.latest_ax_trees.get(&view_id)
                && *seq > prev_seq
            {
                return Ok(nodes.clone());
            }
            let poll_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 50) as u32;
            let _ = self.pump_once(poll_ms)?;
        }
        if let Some((_, nodes)) = self.latest_ax_trees.get(&view_id) {
            return Ok(nodes.clone());
        }
        Err(SurfaceBridgeError::NativeGpu(
            "timed out waiting for HubClient::view_accessibility_tree_received".into(),
        ))
    }

    /// Perform an accessibility action (`"press"`, `"focus"`, `"scroll_into_view"`) on `node_id`.
    pub fn perform_accessibility_action(
        &self,
        view_id: u64,
        node_id: i64,
        action: &str,
    ) -> Result<(), SurfaceBridgeError> {
        let mut req = IpcWriter::new(
            HUB_SERVER_MAGIC,
            MSG_HUB_SERVER_VIEW_PERFORM_ACCESSIBILITY_ACTION,
        );
        req.u64(view_id);
        req.i64(node_id);
        req.byte_string(action);
        self.send_channel.send_payload(&req.bytes)
    }

    /// Snapshot current URL, title, loading state, and crash state for `view_id`.
    #[must_use]
    pub fn view_metadata(&self, view_id: u64) -> HubViewMetadata {
        self.view_meta.get(&view_id).cloned().unwrap_or_default()
    }

    /// Non-blocking / bounded event pump returning the latest presented frame for `target_view_id` if any arrived.
    pub fn poll_presented_frame(
        &mut self,
        target_view_id: u64,
        timeout_ms: u32,
    ) -> Result<Option<PresentedHubFrame>, SurfaceBridgeError> {
        let _ = self.pump_once(timeout_ms)?;
        while self.pump_once(0)? {}
        Ok(self.pending_frames.remove(&target_view_id))
    }
}

impl Drop for LadybirdHubClient {
    fn drop(&mut self) {
        self.send_channel.mark_closed();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn decode_backing_store_ids(r: &mut IpcReader<'_>) -> Result<Vec<i32>, SurfaceBridgeError> {
    let Some(id_count) = r.u32() else {
        return Ok(Vec::new());
    };
    if id_count > MAX_BACKING_STORES_PER_MESSAGE {
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "backing store count {id_count} exceeds maximum {MAX_BACKING_STORES_PER_MESSAGE}"
        )));
    }
    let mut ids = Vec::with_capacity(id_count as usize);
    for _ in 0..id_count {
        let Some(bid) = r.i32() else {
            return Err(SurfaceBridgeError::NativeGpu(
                "truncated backing store ID vector in HubClient message".into(),
            ));
        };
        ids.push(bid);
    }
    Ok(ids)
}

fn read_anonymous_buffer_from_fileport(
    fileport: OwnedMachPort,
    encoded_size: usize,
) -> Result<Vec<u8>, SurfaceBridgeError> {
    if encoded_size == 0 {
        return Ok(Vec::new());
    }
    if encoded_size > MAX_IPC_FRAME_BYTES || !is_valid_port(fileport.name()) {
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "invalid Core::AnonymousBuffer size {encoded_size} or Mach fileport"
        )));
    }
    // SAFETY: `fileport_makefd` converts a valid macOS Mach fileport send right into a new POSIX FD;
    // `fileport` drops immediately after to release the Mach send right (matching `AttachmentMachPort.cpp`).
    let fd = unsafe { fileport_makefd(fileport.name()) };
    drop(fileport);
    if fd < 0 {
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "fileport_makefd failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    const PROT_READ: i32 = 0x1;
    const MAP_SHARED: i32 = 0x1;
    const MAP_FAILED: *mut c_void = !0usize as *mut c_void;
    // SAFETY: Maps `encoded_size` read-only from the kernel SHM fileport FD.
    let mapped = unsafe {
        mmap(
            std::ptr::null_mut(),
            encoded_size,
            PROT_READ,
            MAP_SHARED,
            fd,
            0,
        )
    };
    // SAFETY: Close the POSIX FD promptly after `mmap`.
    unsafe {
        close(fd);
    }
    if mapped == MAP_FAILED || mapped.is_null() {
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "mmap(AnonymousBuffer, {encoded_size}) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let mut out = vec![0u8; encoded_size];
    let mut copied_size: u64 = 0;
    // SAFETY: Copy through `mach_vm_read_overwrite` (matching Ladybird `AnonymousBuffer.cpp`)
    // so any concurrent SHM truncation fails cleanly with an error instead of raising SIGBUS!
    let kr = unsafe {
        mach_vm_read_overwrite(
            task_self(),
            mapped as u64,
            encoded_size as u64,
            out.as_mut_ptr() as u64,
            &raw mut copied_size,
        )
    };
    // SAFETY: Unmap temporary SHM mapping immediately after copy.
    unsafe {
        munmap(mapped, encoded_size);
    }
    if kr != KERN_SUCCESS || copied_size != (encoded_size as u64) {
        return Err(SurfaceBridgeError::NativeGpu(format!(
            "mach_vm_read_overwrite(AnonymousBuffer) failed: kr=0x{kr:08x}, copied={copied_size}/{encoded_size}"
        )));
    }
    Ok(out)
}

fn decode_accessibility_tree(bytes: &[u8]) -> Option<Vec<HubAccessibilityNode>> {
    const MAX_AX_NODES: usize = 200_000;
    let mut r = IpcReader::new(bytes);
    let count = r.u32()? as usize;
    if count > MAX_AX_NODES {
        return None;
    }
    let mut nodes = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let node_id = r.i64()?;
        let parent_id = r.i64()?;
        let child_count = r.u32()? as usize;
        if child_count > MAX_AX_NODES {
            return None;
        }
        let mut child_ids = Vec::with_capacity(child_count.min(256));
        for _ in 0..child_count {
            child_ids.push(r.i64()?);
        }
        let role = r.byte_string()?;
        let name = r.byte_string()?;
        let bounds_px = (r.i32()?, r.i32()?, r.i32()?, r.i32()?);
        let is_focused = r.bool()?;
        let is_disabled = r.bool()?;
        let _heading_level = r.i32()?;
        let _hierarchical_level = r.i32()?;
        let _is_selected = r.bool()?;
        let _checked_state = r.u8()?;
        let _expanded_state = r.u8()?;
        let is_editable = r.bool()?;
        let _is_multi_line = r.bool()?;
        let _is_password = r.bool()?;
        let _is_read_only = r.bool()?;
        let _is_required = r.bool()?;
        let _is_invalid = r.bool()?;
        let _is_multi_selectable = r.bool()?;
        let _pressed_state = r.u8()?;
        let _is_visited = r.bool()?;
        let _caret_offset = r.i32()?;
        let _selection_start = r.i32()?;
        let _selection_end = r.i32()?;

        let mut value = None;
        if r.bool()? {
            // AccessibilityNodeDetails (`AccessibilityNodeData.ipc`)
            let _description = r.byte_string()?;
            let val = r.byte_string()?;
            if !val.is_empty() || is_editable {
                value = Some(val);
            }
            let _url = r.byte_string()?;
            let _language = r.byte_string()?;
            let _live = r.byte_string()?;
            let _keybinding = r.byte_string()?;
            let _col_span = r.i32()?;
            let _row_span = r.i32()?;
            let _cell_col = r.i32()?;
            let _tbl_rows = r.i32()?;
            let _tbl_cols = r.i32()?;
            let _tbl_caption = r.i64()?;
            let _tbl_summary = r.byte_string()?;
            let col_hdr_len = r.u32()? as usize;
            let _ = r.read_exact(col_hdr_len.checked_mul(8)?)?;
            let row_hdr_len = r.u32()? as usize;
            let _ = r.read_exact(row_hdr_len.checked_mul(8)?)?;
            for _ in 0..4 {
                if r.bool()? {
                    let _ = r.f64()?;
                }
            }
        }
        if r.bool()? {
            // AccessibilityTextStyle: 7 Strings
            for _ in 0..7 {
                let _ = r.byte_string()?;
            }
        }
        if r.bool()? {
            // AccessibilityTextGeometry: Vector<i32>
            let geom_len = r.u32()? as usize;
            let _ = r.read_exact(geom_len.checked_mul(4)?)?;
        }
        if is_editable && value.is_none() {
            value = Some(String::new());
        }
        nodes.push(HubAccessibilityNode {
            node_id,
            parent_id,
            child_ids,
            role,
            name,
            bounds_px,
            is_focused,
            is_disabled,
            is_editable,
            value,
        });
    }

    // Resolve ancestor-relative bounds into viewport-relative bounds (`resolve_accessibility_bounds`).
    let mut origins: BTreeMap<i64, (i32, i32)> = BTreeMap::new();
    for node in &mut nodes {
        let (px, py) = origins.get(&node.parent_id).copied().unwrap_or((0, 0));
        if node.bounds_px == (0, 0, 0, 0) {
            origins.insert(node.node_id, (px, py));
            continue;
        }
        node.bounds_px.0 = node.bounds_px.0.saturating_add(px);
        node.bounds_px.1 = node.bounds_px.1.saturating_add(py);
        origins.insert(node.node_id, (node.bounds_px.0, node.bounds_px.1));
    }
    Some(nodes)
}

fn check_hub_child_alive(child: &mut Child) -> Result<(), SurfaceBridgeError> {
    match child.try_wait() {
        Ok(Some(status)) => Err(SurfaceBridgeError::NativeGpu(format!(
            "ladybird-hub exited unexpectedly with status {status}"
        ))),
        Ok(None) => Ok(()),
        Err(e) => Err(SurfaceBridgeError::NativeGpu(format!(
            "failed to poll ladybird-hub child status: {e}"
        ))),
    }
}

fn accept_bootstrap_handshake(
    bootstrap_recv: &OwnedMachPort,
    child: &mut Child,
    timeout: Duration,
) -> Result<(OwnedMachPort, OwnedMachPort), SurfaceBridgeError> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        check_hub_child_alive(child)?;
        let mut buf = AlignedBuf::new(BOOTSTRAP_REQUEST_SIZE + AUDIT_TRAILER_SIZE);
        // SAFETY: Receives Ladybird's bootstrap Mach message on our registered receive port.
        let kr = unsafe {
            mach_msg(
                buf.as_mut_ptr(),
                MACH_RCV_MSG | MACH_RCV_TIMEOUT | (MACH_RCV_TRAILER_AUDIT << 24),
                0,
                buf.len_bytes() as u32,
                bootstrap_recv.name(),
                100,
                MACH_PORT_NULL,
            )
        };
        if kr == MACH_RCV_TIMED_OUT {
            continue;
        }
        if kr != MACH_MSG_SUCCESS {
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "bootstrap receive failed: 0x{kr:08x}"
            )));
        }
        let bytes = buf.as_bytes_mut();
        let bits = read_u32(bytes, 0).unwrap_or(0);
        let size = read_u32(bytes, 4).unwrap_or(0) as usize;
        let reply_port = read_u32(bytes, 8).unwrap_or(MACH_PORT_NULL);
        let id = read_u32(bytes, 20).unwrap_or(0) as i32;
        if id != SELF_TASK_NAME_PORT_MESSAGE_ID
            || (bits & MACH_MSGH_BITS_COMPLEX) == 0
            || size != BOOTSTRAP_REQUEST_SIZE
            || !is_valid_port(reply_port)
        {
            // SAFETY: Clean up malformed message descriptors.
            unsafe { mach_msg_destroy(buf.as_mut_ptr()) };
            continue;
        }
        // Adopt and drop the child's task name port cleanly; retain the send-once reply port.
        let task_name_port = read_u32(bytes, HEADER_SIZE + BODY_SIZE).unwrap_or(MACH_PORT_NULL);
        if is_valid_port(task_name_port) {
            drop(OwnedMachPort::adopt(task_name_port, PortRight::Send));
        }
        let reply_port = OwnedMachPort::adopt(reply_port, PortRight::SendOnce);

        // Allocate paired bidirectional Mach ports for Hub <-> Platinum UI transport.
        let local_recv = OwnedMachPort::allocate_receive()?;
        let local_send_for_hub = local_recv.make_send()?;
        let remote_recv_for_hub = OwnedMachPort::allocate_receive()?;
        let remote_send = remote_recv_for_hub.make_send()?;

        const REPLY_SIZE: usize = HEADER_SIZE + BODY_SIZE + 2 * PORT_DESCRIPTOR_SIZE;
        let mut reply = AlignedBuf::new(REPLY_SIZE);
        let reply_port_raw = reply_port.release();
        let hub_recv_raw = remote_recv_for_hub.release();
        let hub_send_raw = local_send_for_hub.release();
        {
            let rbytes = reply.as_bytes_mut();
            rbytes[..REPLY_SIZE].fill(0);
            write_header(
                rbytes,
                msgh_bits(MACH_MSG_TYPE_MOVE_SEND_ONCE, 0) | MACH_MSGH_BITS_COMPLEX,
                REPLY_SIZE,
                reply_port_raw,
                IPC_CHANNEL_PORTS_MESSAGE_ID,
            );
            write_u32(rbytes, HEADER_SIZE, 2);
            let mut off = HEADER_SIZE + BODY_SIZE;
            for (name, disp) in [
                (hub_recv_raw, MACH_MSG_TYPE_MOVE_RECEIVE),
                (hub_send_raw, MACH_MSG_TYPE_MOVE_SEND),
            ] {
                write_u32(rbytes, off, name);
                write_u32(
                    rbytes,
                    off + 8,
                    (disp << 16) | (u32::from(MACH_MSG_PORT_DESCRIPTOR) << 24),
                );
                off += PORT_DESCRIPTOR_SIZE;
            }
        }
        // SAFETY: Sends the paired Mach transport rights back through `reply_port_raw`.
        let send_kr = unsafe {
            mach_msg(
                reply.as_mut_ptr(),
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                REPLY_SIZE as u32,
                0,
                MACH_PORT_NULL,
                5_000,
                MACH_PORT_NULL,
            )
        };
        if send_kr != MACH_MSG_SUCCESS {
            // Only pseudo-received unsent messages (`MACH_SEND_TIMED_OUT` / `MACH_SEND_INTERRUPTED`)
            // leave unconsumed rights in the user-space buffer (`RUST-004`).
            if send_kr == 0x1000_0004 || send_kr == 0x1000_0007 {
                // SAFETY: Reclaim pseudo-received rights when send timed out or was interrupted.
                unsafe { mach_msg_destroy(reply.as_mut_ptr()) };
            }
            return Err(SurfaceBridgeError::NativeGpu(format!(
                "bootstrap reply send failed: 0x{send_kr:08x}"
            )));
        }
        return Ok((local_recv, remote_send));
    }

    Err(SurfaceBridgeError::NativeGpu(
        "timed out waiting for ladybird-hub Mach bootstrap connection".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_mach_frames_and_oversized_backing_store_counts_reject_without_panic_or_ub() {
        // 1. Truncated inline message (`size == 24`, missing 4-byte payload length header)
        let mut inline_24 = AlignedBuf::new(64);
        write_header(
            inline_24.as_bytes_mut(),
            0,
            HEADER_SIZE,
            MACH_PORT_NULL,
            IPC_INLINE_DATA_MESSAGE_ID,
        );
        assert!(decode_received_mach_frame(&mut inline_24, false).is_err());

        // 2. Complex OOL message with `desc_count == 0`
        let mut complex_zero = AlignedBuf::new(64);
        write_header(
            complex_zero.as_bytes_mut(),
            MACH_MSGH_BITS_COMPLEX,
            HEADER_SIZE + BODY_SIZE + OOL_DESCRIPTOR_SIZE,
            MACH_PORT_NULL,
            IPC_DATA_MESSAGE_ID,
        );
        write_u32(complex_zero.as_bytes_mut(), HEADER_SIZE, 0);
        assert!(decode_received_mach_frame(&mut complex_zero, false).is_err());

        // 3. Complex OOL message whose descriptor type byte is PORT instead of OOL
        let mut complex_bad_desc = AlignedBuf::new(64);
        write_header(
            complex_bad_desc.as_bytes_mut(),
            MACH_MSGH_BITS_COMPLEX,
            HEADER_SIZE + BODY_SIZE + OOL_DESCRIPTOR_SIZE,
            MACH_PORT_NULL,
            IPC_DATA_MESSAGE_ID,
        );
        write_u32(complex_bad_desc.as_bytes_mut(), HEADER_SIZE, 1);
        write_u32(
            complex_bad_desc.as_bytes_mut(),
            HEADER_SIZE + BODY_SIZE + 8,
            u32::from(MACH_MSG_PORT_DESCRIPTOR) << 24,
        );
        assert!(decode_received_mach_frame(&mut complex_bad_desc, false).is_err());

        // 4. Valid inline message decodes cleanly
        let mut valid_inline = AlignedBuf::new(64);
        let msg_len = HEADER_SIZE + INLINE_PAYLOAD_HEADER_SIZE + 4;
        write_header(
            valid_inline.as_bytes_mut(),
            0,
            msg_len,
            MACH_PORT_NULL,
            IPC_INLINE_DATA_MESSAGE_ID,
        );
        write_u32(valid_inline.as_bytes_mut(), HEADER_SIZE, 4);
        valid_inline.as_bytes_mut()[HEADER_SIZE + 4..HEADER_SIZE + 8]
            .copy_from_slice(&[1, 2, 3, 4]);
        let decoded = decode_received_mach_frame(&mut valid_inline, false)
            .expect("valid inline")
            .expect("some frame");
        assert_eq!(decoded.payload, vec![1, 2, 3, 4]);

        // 5. `u32::MAX` backing-store count rejected immediately without 16 GiB allocation or spin
        let malicious = u32::MAX.to_ne_bytes();
        let mut reader = IpcReader::new(&malicious);
        assert!(decode_backing_store_ids(&mut reader).is_err());
    }
}
