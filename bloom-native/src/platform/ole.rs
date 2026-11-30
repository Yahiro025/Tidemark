//! OLE drag-and-drop: `IDropTarget` implementation and data-object reads.
//!
//! Two directions, one owner:
//!
//! - **Drag in.** `RevokeDragDrop` clears whatever target the framework had on
//!   the notch and its current descendants (GPUI creates its render child after
//!   the window, and OLE does not fall back to an ancestor), then our target is
//!   registered on each. The pure [`OleTargetMachine`] decides whether an event
//!   is still live, so a revoked target cannot deliver a stale drop while a
//!   re-install is in flight.
//! - **Drag out.** [`start_single_file_drag_out`] runs `OleInitialize` and
//!   `DoDragDrop` on a dedicated apartment-threaded worker, so the UI thread
//!   never blocks for the length of a drag. v1 drags one file; the batch case is
//!   a locked scope cut (plan §5.2 decision 2).
//!
//! `windows` 0.62 declares `STGMEDIUM`, `IDataObject::GetData`, and the
//! `#[implement(IDataObject)]` machinery only behind
//! `Win32_System_Com_StructuredStorage`, which this crate's pinned feature list
//! does not enable (and P5 must not edit `Cargo.toml`). The two places that need
//! it therefore use the ABI-stable shape directly: [`RawStgMedium`] mirrors the
//! public `STGMEDIUM` layout, and the drag source implements the fixed
//! `IDataObject` vtable itself. Both are documented at the call site.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows::core::{implement, Interface, Ref, BOOL, GUID, HRESULT};
use windows::Win32::Foundation::{
    GlobalFree, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HGLOBAL, HWND, LPARAM, POINT,
    POINTL, S_OK,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{
    IDataObject, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize,
    OleUninitialize, RegisterDragDrop, RevokeDragDrop, CF_HDROP, CF_UNICODETEXT, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{DragQueryFileW, SHCreateStdEnumFmtEtc, HDROP};
use windows::Win32::UI::WindowsAndMessaging::EnumChildWindows;

/// Upper bound on accepted text drops (~128k UTF-16 units). Anything larger is
/// treated as unsupported rather than truncated.
const MAX_TEXT_UNITS: usize = 1 << 17;

const DV_E_FORMATETC: HRESULT = HRESULT(0x8004_0064u32 as i32);
const DRAGDROP_S_CANCEL: HRESULT = HRESULT(0x0004_0101u32 as i32);
const DRAGDROP_S_DROP: HRESULT = HRESULT(0x0004_0100u32 as i32);
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = HRESULT(0x0004_0102u32 as i32);

/// What a drag carries that the shelf accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OlePayload {
    Files(Vec<String>),
    Text(String),
}

/// What the notch is told about a live drag. Positions are client pixels of the
/// target window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OleDropEvent {
    Enter { payload: OlePayload, x: i32, y: i32 },
    Leave,
    Drop(OlePayload),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OleTargetState {
    /// No registration attempted yet.
    Idle,
    /// Registered; the next `DragEnter` is live.
    Registered,
    /// A drag is over the notch and its payload was accepted.
    Hovering,
    /// Torn down; every drag event is refused until a fresh registration.
    Revoked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OleDragEvent {
    Register,
    DragEnter,
    DragOver,
    Drop,
    DragLeave,
    Revoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DragDecision {
    pub accepted: bool,
    pub state: OleTargetState,
}

/// Pure gate in front of the COM target. A revoked target must reject every
/// event, which is what stops a drop from landing after the notch moved or the
/// window was re-created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OleTargetMachine {
    state: OleTargetState,
}

impl OleTargetMachine {
    pub const fn new() -> Self {
        Self {
            state: OleTargetState::Idle,
        }
    }

    pub fn state(self) -> OleTargetState {
        self.state
    }

    pub fn apply(&mut self, event: OleDragEvent) -> DragDecision {
        let mut accepted = false;
        self.state = match event {
            OleDragEvent::Register => {
                accepted = true;
                OleTargetState::Registered
            }
            OleDragEvent::Revoke => OleTargetState::Revoked,
            OleDragEvent::DragEnter => {
                if self.state == OleTargetState::Registered {
                    accepted = true;
                    OleTargetState::Hovering
                } else {
                    self.state
                }
            }
            OleDragEvent::DragOver => {
                accepted = self.state == OleTargetState::Hovering;
                self.state
            }
            OleDragEvent::Drop => {
                if self.state == OleTargetState::Hovering {
                    accepted = true;
                    OleTargetState::Registered
                } else {
                    self.state
                }
            }
            OleDragEvent::DragLeave => {
                if self.state == OleTargetState::Hovering {
                    OleTargetState::Registered
                } else {
                    self.state
                }
            }
        };
        DragDecision {
            accepted,
            state: self.state,
        }
    }
}

impl Default for OleTargetMachine {
    fn default() -> Self {
        Self::new()
    }
}

static TARGET_STATE: Mutex<OleTargetMachine> = Mutex::new(OleTargetMachine::new());

fn transition(event: OleDragEvent) -> DragDecision {
    let mut guard = TARGET_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.apply(event)
}

/// Keeps every registered target alive for as long as OLE holds it. The COM
/// pointers are only ever used by OLE, which marshals calls itself.
struct TargetStore(#[allow(dead_code)] Vec<IDropTarget>);

unsafe impl Send for TargetStore {}

static DROP_TARGETS: Mutex<Option<TargetStore>> = Mutex::new(None);

/// Mirror of the public `STGMEDIUM` layout, used because the typed window is
/// feature-gated. Field order and padding follow the C struct: `tymed`, the
/// 8-byte medium union (`hGlobal` for us), then the release pointer.
#[repr(C)]
struct RawStgMedium {
    tymed: u32,
    h_global: HGLOBAL,
    p_unk_for_release: *mut c_void,
}

impl RawStgMedium {
    const fn empty() -> Self {
        Self {
            tymed: 0,
            h_global: HGLOBAL(std::ptr::null_mut()),
            p_unk_for_release: std::ptr::null_mut(),
        }
    }
}

#[link(name = "ole32")]
extern "system" {
    /// Releases a medium obtained from `IDataObject::GetData`. Declared here for
    /// the same feature reason as [`RawStgMedium`].
    fn ReleaseStgMedium(pmedium: *mut RawStgMedium);
}

/// `IDataObject::GetData` as the COM ABI declares it. Fixed slot 3 after
/// `QueryInterface`, `AddRef`, and `Release`.
type GetDataFn =
    unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut RawStgMedium) -> HRESULT;

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn text_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_UNICODETEXT.0,
        ..hdrop_format()
    }
}

/// What a drag carries: files first, then selected text. `None` when it carries
/// neither.
unsafe fn extract_payload(data: &IDataObject) -> Option<OlePayload> {
    if let Some(paths) = unsafe { extract_files(data) } {
        return Some(OlePayload::Files(paths));
    }
    unsafe { extract_text(data) }.map(OlePayload::Text)
}

unsafe fn get_medium(data: &IDataObject, format: &FORMATETC) -> Option<RawStgMedium> {
    let raw = data.as_raw();
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a live COM interface pointer. Slot 3 of an `IDataObject`
    // vtable is `GetData`; the vtable itself always starts with the three
    // `IUnknown` slots, and each slot holds the function pointer itself.
    let get_data: GetDataFn = unsafe { *(raw as *const GetDataFn).add(3) };
    if (get_data as usize) == 0 {
        return None;
    }
    let mut medium = RawStgMedium::empty();
    let hr = unsafe { get_data(raw, format, &mut medium) };
    if hr.is_err() {
        return None;
    }
    Some(medium)
}

unsafe fn extract_files(data: &IDataObject) -> Option<Vec<String>> {
    let format = hdrop_format();
    let mut medium = unsafe { get_medium(data, &format) }?;
    let paths = unsafe { read_files(&medium) };
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

/// Copies file names out of an obtained `TYMED_HGLOBAL` medium. The caller keeps
/// ownership of `medium` and must release it.
unsafe fn read_files(medium: &RawStgMedium) -> Option<Vec<String>> {
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    let hdrop = HDROP(medium.h_global.0);
    let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
    if count == 0 {
        return None;
    }
    let mut paths = Vec::with_capacity(count as usize);
    for index in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
        let mut buffer = vec![0u16; len + 1];
        unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) };
        paths.push(String::from_utf16_lossy(&buffer[..len]));
    }
    Some(paths)
}

unsafe fn extract_text(data: &IDataObject) -> Option<String> {
    let format = text_format();
    let mut medium = unsafe { get_medium(data, &format) }?;
    let text = unsafe { read_text(&medium) };
    unsafe { ReleaseStgMedium(&mut medium) };
    text
}

unsafe fn read_text(medium: &RawStgMedium) -> Option<String> {
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    let ptr = unsafe { GlobalLock(medium.h_global) } as *const u16;
    if ptr.is_null() {
        return None;
    }

    // Bound the scan by the allocation: a malformed data object could offer a
    // buffer without a terminator.
    let allocation_units = unsafe { GlobalSize(medium.h_global) } / 2;
    let max_units = allocation_units.min(MAX_TEXT_UNITS);
    let mut len = 0usize;
    while len < max_units && unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let text = if len >= MAX_TEXT_UNITS || len >= max_units {
        None
    } else {
        Some(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(ptr, len)
        }))
    };
    let _ = unsafe { GlobalUnlock(medium.h_global) };

    match text {
        Some(text) if !text.trim().is_empty() => Some(text),
        _ => None,
    }
}

#[implement(IDropTarget)]
struct ShelfDropTarget {
    hwnd: HWND,
    sender: flume::Sender<OleDropEvent>,
    cursor_effect: UnsafeCell<DROPEFFECT>,
}

impl ShelfDropTarget {
    unsafe fn client_point(&self, point: &POINTL) -> POINT {
        let mut point = POINT {
            x: point.x,
            y: point.y,
        };
        let _ = unsafe { ScreenToClient(self.hwnd, &mut point) };
        point
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for ShelfDropTarget_Impl {
    fn DragEnter(
        &self,
        pdata: Ref<'_, IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let decision = transition(OleDragEvent::DragEnter);
        let payload = if decision.accepted {
            pdata
                .as_ref()
                .and_then(|data| unsafe { extract_payload(data) })
        } else {
            None
        };
        let Some(payload) = payload else {
            // Nothing usable, or a revoked target: refuse the drag outright.
            if decision.accepted {
                transition(OleDragEvent::DragLeave);
            }
            unsafe {
                *self.cursor_effect.get() = DROPEFFECT_NONE;
                *effect = DROPEFFECT_NONE;
            }
            return Ok(());
        };

        unsafe {
            *self.cursor_effect.get() = DROPEFFECT_COPY;
            *effect = DROPEFFECT_COPY;
        }
        let point = unsafe { self.client_point(pt) };
        let _ = self.sender.send(OleDropEvent::Enter {
            payload,
            x: point.x,
            y: point.y,
        });
        Ok(())
    }

    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe { *effect = *self.cursor_effect.get() };
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        let decision = transition(OleDragEvent::DragLeave);
        if decision.state != OleTargetState::Hovering {
            unsafe { *self.cursor_effect.get() = DROPEFFECT_NONE };
        }
        let _ = self.sender.send(OleDropEvent::Leave);
        Ok(())
    }

    fn Drop(
        &self,
        pdata: Ref<'_, IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        _effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let decision = transition(OleDragEvent::Drop);
        unsafe { *self.cursor_effect.get() = DROPEFFECT_NONE };
        if !decision.accepted {
            return Ok(());
        }
        if let Some(payload) = pdata
            .as_ref()
            .and_then(|data| unsafe { extract_payload(data) })
        {
            let _ = self.sender.send(OleDropEvent::Drop(payload));
        }
        Ok(())
    }
}

struct InstallCtx {
    sender: flume::Sender<OleDropEvent>,
    targets: Vec<IDropTarget>,
}

unsafe fn install_on(hwnd: HWND, sender: &flume::Sender<OleDropEvent>, out: &mut Vec<IDropTarget>) {
    let target: IDropTarget = ShelfDropTarget {
        hwnd,
        sender: sender.clone(),
        cursor_effect: UnsafeCell::new(DROPEFFECT_NONE),
    }
    .into();
    // A stale framework target makes OLE skip ancestors on the way down, so it
    // is revoked before ours is registered.
    let _ = unsafe { RevokeDragDrop(hwnd) };
    if unsafe { RegisterDragDrop(hwnd, &target) }.is_ok() {
        out.push(target);
    }
}

/// (Re)registers the shelf drop target on `hwnd` and all its current
/// descendants. Safe to call repeatedly; existing registrations are replaced.
/// Returns false when OLE refused the toplevel registration (usually a thread
/// that never initialised COM).
pub fn install_drop_target(hwnd: HWND, sender: flume::Sender<OleDropEvent>) -> bool {
    let _ = transition(OleDragEvent::Register);
    // OLE needs an apartment on this thread. A previous `OleInitialize` on the
    // same thread reports `S_FALSE`; a mismatched mode reports `RPC_E_CHANGED_MODE`
    // and registration still works, so the result is not fatal.
    unsafe {
        let _ = OleInitialize(None);
    };

    let mut ctx = InstallCtx {
        sender,
        targets: Vec::new(),
    };
    unsafe {
        install_on(hwnd, &ctx.sender, &mut ctx.targets);
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(child_proc),
            LPARAM(&mut ctx as *mut InstallCtx as isize),
        );
    }
    let registered = !ctx.targets.is_empty();
    if let Ok(mut guard) = DROP_TARGETS.lock() {
        *guard = Some(TargetStore(ctx.targets));
    }
    registered
}

unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
    let installed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let ctx = &mut *(lparam.0 as *mut InstallCtx);
        install_on(child, &ctx.sender, &mut ctx.targets);
    }));
    BOOL(i32::from(installed.is_ok()))
}

/// Tears the target down. Every later drag event is refused until a fresh
/// [`install_drop_target`], and OLE drops its reference to our target.
pub fn revoke_drop_target(hwnd: HWND) {
    let _ = transition(OleDragEvent::Revoke);
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
    if let Ok(mut guard) = DROP_TARGETS.lock() {
        *guard = None;
    }
}

// ---------------------------------------------------------------------------
// Drag source: one file, on its own apartment-threaded worker.
// ---------------------------------------------------------------------------

/// `DROPFILES` followed by the UTF-16 file list. The C struct is
/// `DWORD pFiles; POINT pt; BOOL fNC; BOOL fWide`, 20 bytes.
#[repr(C)]
struct DropFiles {
    p_files: u32,
    pt: POINT,
    f_nc: i32,
    f_wide: i32,
}

#[repr(C)]
struct DataObjectVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_data:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut RawStgMedium) -> HRESULT,
    get_data_here:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut RawStgMedium) -> HRESULT,
    query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> HRESULT,
    get_canonical_format_etc:
        unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut FORMATETC) -> HRESULT,
    set_data: unsafe extern "system" fn(
        *mut c_void,
        *const FORMATETC,
        *const RawStgMedium,
        BOOL,
    ) -> HRESULT,
    enum_format_etc: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
    d_advise: unsafe extern "system" fn(
        *mut c_void,
        *const FORMATETC,
        u32,
        *mut c_void,
        *mut u32,
    ) -> HRESULT,
    d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

/// Hand-built `IDataObject` for a single file. `windows` cannot expand
/// `#[implement(IDataObject)]` without `Win32_System_Com_StructuredStorage`, so
/// the fixed vtable is written out; the object only ever offers `CF_HDROP`.
#[repr(C)]
struct ShelfDataObject {
    vtbl: *const DataObjectVtbl,
    refs: AtomicU32,
    /// Absolute path, NUL-terminated, laid out for `DROPFILES`.
    path_wide: Vec<u16>,
}

static DATA_OBJECT_VTBL: DataObjectVtbl = DataObjectVtbl {
    query_interface: data_object_query_interface,
    add_ref: data_object_add_ref,
    release: data_object_release,
    get_data: data_object_get_data,
    get_data_here: data_object_not_implemented_medium,
    query_get_data: data_object_query_get_data,
    get_canonical_format_etc: data_object_not_implemented_canonical,
    set_data: data_object_not_implemented_set_data,
    enum_format_etc: data_object_enum_format_etc,
    d_advise: data_object_not_implemented_advise,
    d_unadvise: data_object_not_implemented_unadvise,
    enum_d_advise: data_object_not_implemented_enum_advise,
};

// The vtable cannot be filled with closures: only `unsafe extern "system" fn`
// items coerce into the function-pointer fields.
unsafe extern "system" fn data_object_not_implemented_medium(
    _this: *mut c_void,
    _format: *const FORMATETC,
    _medium: *mut RawStgMedium,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_object_not_implemented_canonical(
    _this: *mut c_void,
    _format: *const FORMATETC,
    _out: *mut FORMATETC,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_object_not_implemented_set_data(
    _this: *mut c_void,
    _format: *const FORMATETC,
    _medium: *const RawStgMedium,
    _release: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_object_not_implemented_advise(
    _this: *mut c_void,
    _format: *const FORMATETC,
    _flags: u32,
    _sink: *mut c_void,
    _connection: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_object_not_implemented_unadvise(
    _this: *mut c_void,
    _connection: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_object_not_implemented_enum_advise(
    _this: *mut c_void,
    _out: *mut *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

fn guid_unknown() -> GUID {
    GUID::from_u128(0x0000_0000_0000_0000_c000_0000_0000_0046)
}

fn guid_idata_object() -> GUID {
    GUID::from_u128(0x0000_010e_0000_0000_c000_0000_0000_0046)
}

unsafe extern "system" fn data_object_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        unsafe { *out = std::ptr::null_mut() };
        return E_POINTER;
    }
    let wanted = unsafe { *riid };
    if wanted != guid_unknown() && wanted != guid_idata_object() {
        unsafe { *out = std::ptr::null_mut() };
        return E_NOINTERFACE;
    }
    unsafe {
        *out = this;
        data_object_add_ref(this);
    }
    S_OK
}

unsafe extern "system" fn data_object_add_ref(this: *mut c_void) -> u32 {
    let object = unsafe { &*(this as *const ShelfDataObject) };
    object.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn data_object_release(this: *mut c_void) -> u32 {
    let object = unsafe { &*(this as *const ShelfDataObject) };
    let remaining = object.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if remaining == 0 {
        drop(unsafe { Box::from_raw(this as *mut ShelfDataObject) });
    }
    remaining
}

/// Copies the path into a `DROPFILES` block. OLE takes ownership and frees it
/// through `ReleaseStgMedium`.
unsafe fn build_drop_files(path_wide: &[u16]) -> Option<HGLOBAL> {
    let header = std::mem::size_of::<DropFiles>();
    let bytes = header + std::mem::size_of_val(path_wide);
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes) }.ok()?;
    let base = unsafe { GlobalLock(hglobal) } as *mut u8;
    if base.is_null() {
        let _ = unsafe { GlobalFree(Some(hglobal)) };
        return None;
    }
    let files = DropFiles {
        p_files: header as u32,
        pt: POINT { x: 0, y: 0 },
        f_nc: 0,
        f_wide: 1,
    };
    unsafe {
        std::ptr::write_unaligned(base as *mut DropFiles, files);
        std::ptr::copy_nonoverlapping(
            path_wide.as_ptr(),
            base.add(header) as *mut u16,
            path_wide.len(),
        );
        let _ = GlobalUnlock(hglobal);
    }
    Some(hglobal)
}

unsafe extern "system" fn data_object_get_data(
    this: *mut c_void,
    format: *const FORMATETC,
    medium: *mut RawStgMedium,
) -> HRESULT {
    if format.is_null() || medium.is_null() {
        return E_POINTER;
    }
    let format = unsafe { *format };
    if format.cfFormat != CF_HDROP.0 || format.lindex != -1 {
        return DV_E_FORMATETC;
    }
    if format.tymed & (TYMED_HGLOBAL.0 as u32) == 0 {
        return DV_E_FORMATETC;
    }
    let object = unsafe { &*(this as *const ShelfDataObject) };
    let Some(hglobal) = (unsafe { build_drop_files(&object.path_wide) }) else {
        return E_OUTOFMEMORY;
    };
    unsafe {
        *medium = RawStgMedium {
            tymed: TYMED_HGLOBAL.0 as u32,
            h_global: hglobal,
            p_unk_for_release: std::ptr::null_mut(),
        };
    }
    S_OK
}

unsafe extern "system" fn data_object_query_get_data(
    _this: *mut c_void,
    format: *const FORMATETC,
) -> HRESULT {
    if format.is_null() {
        return E_POINTER;
    }
    let format = unsafe { *format };
    if format.cfFormat == CF_HDROP.0 && format.lindex == -1 {
        S_OK
    } else {
        DV_E_FORMATETC
    }
}

unsafe extern "system" fn data_object_enum_format_etc(
    _this: *mut c_void,
    direction: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = std::ptr::null_mut() };
    if direction != DATADIR_GET.0 as u32 {
        return E_NOTIMPL;
    }
    match unsafe { SHCreateStdEnumFmtEtc(&[hdrop_format()]) } {
        Ok(enumerator) => {
            unsafe { *out = enumerator.into_raw() };
            S_OK
        }
        Err(error) => error.code(),
    }
}

/// Wraps the hand-built object in the typed interface, which owns its initial
/// reference and releases it when dropped.
fn new_file_data_object(path: &Path) -> Option<IDataObject> {
    let mut path_wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    path_wide.push(0);
    let object = Box::new(ShelfDataObject {
        vtbl: &DATA_OBJECT_VTBL,
        refs: AtomicU32::new(1),
        path_wide,
    });
    let raw = Box::into_raw(object) as *mut c_void;
    // SAFETY: the vtable follows the `IDataObject` ABI and the boxed object stays
    // alive until its last `Release`.
    Some(unsafe { IDataObject::from_raw(raw) })
}

#[implement(IDropSource)]
struct ShelfDropSource;

#[allow(non_snake_case)]
impl IDropSource_Impl for ShelfDropSource_Impl {
    fn QueryContinueDrag(&self, escape_pressed: BOOL, key_state: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape_pressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if key_state.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Starts dragging one shelf file out to Explorer. The drag runs on a dedicated
/// apartment-threaded worker: `DoDragDrop` does not return until the user drops
/// or cancels, so running it on the UI thread would freeze the notch.
pub fn start_single_file_drag_out(path: impl Into<std::path::PathBuf>) -> std::io::Result<()> {
    let path = path.into();
    std::thread::Builder::new()
        .name("bloom-native-drag-out".to_string())
        .spawn(move || unsafe { run_drag_out(&path) })
        .map(|_| ())
}

unsafe fn run_drag_out(path: &Path) {
    if unsafe { OleInitialize(None) }.is_err() {
        return;
    }
    if let Some(data) = new_file_data_object(path) {
        let source: IDropSource = ShelfDropSource.into();
        let mut effect = DROPEFFECT_NONE;
        // Copy and move are both offered; Explorer picks by modifier key.
        let _ = unsafe {
            DoDragDrop(
                &data,
                &source,
                DROPEFFECT_COPY | DROPEFFECT_MOVE,
                &mut effect,
            )
        };
    }
    unsafe { OleUninitialize() };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ole_target_state_machine_rejects_drop_after_revoke() {
        let mut machine = OleTargetMachine::new();
        assert_eq!(machine.state(), OleTargetState::Idle);

        // Nothing is accepted before registration.
        assert!(!machine.apply(OleDragEvent::DragEnter).accepted);
        assert!(!machine.apply(OleDragEvent::Drop).accepted);

        assert!(machine.apply(OleDragEvent::Register).accepted);
        assert_eq!(machine.state(), OleTargetState::Registered);

        assert!(machine.apply(OleDragEvent::DragEnter).accepted);
        assert_eq!(machine.state(), OleTargetState::Hovering);
        assert!(machine.apply(OleDragEvent::DragOver).accepted);
        assert!(machine.apply(OleDragEvent::Drop).accepted);
        assert_eq!(machine.state(), OleTargetState::Registered);

        // A second enter/leave cycle returns to registered without a drop.
        assert!(machine.apply(OleDragEvent::DragEnter).accepted);
        assert!(!machine.apply(OleDragEvent::DragLeave).accepted);
        assert_eq!(machine.state(), OleTargetState::Registered);

        machine.apply(OleDragEvent::Revoke);
        assert_eq!(machine.state(), OleTargetState::Revoked);

        // Every event after revoke is refused, including a drop that arrives
        // while the old target is still registered with OLE.
        for event in [
            OleDragEvent::DragEnter,
            OleDragEvent::DragOver,
            OleDragEvent::Drop,
            OleDragEvent::DragLeave,
        ] {
            let decision = machine.apply(event);
            assert!(!decision.accepted, "{event:?} must be refused after revoke");
            assert_eq!(decision.state, OleTargetState::Revoked);
        }

        // Re-registering revives the machine, so an Explorer restart is not
        // permanent.
        assert!(machine.apply(OleDragEvent::Register).accepted);
        assert!(machine.apply(OleDragEvent::DragEnter).accepted);
    }
}
