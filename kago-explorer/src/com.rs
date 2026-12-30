//! the COM side: a class factory and the `IExplorerCommand` Explorer
//! calls. `GetTitle`, `GetIcon` and `GetState` stay quick, as Explorer asks them
//! while the menu opens; the program starts in `Invoke`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, HMODULE,
    S_FALSE,
};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::UI::Shell::{
    IEnumExplorerCommand, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW,
    SIGDN_FILESYSPATH,
};
use windows_core::{
    BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement,
};

use crate::config::{Config, FILE_NAME, MAX_SIZE};

/// `ECS_ENABLED`: the entry shows and can be picked.
const SHOWN: u32 = 0;
/// `ECF_DEFAULT`: a plain entry, no submenu.
const PLAIN: u32 = 0;

/// the folder this dll sits in, found from an address inside it.
fn own_folder() -> Option<PathBuf> {
    let mut module = HMODULE::default();
    let anchor = own_folder as *const c_void;
    // SAFETY: the address is this function's, inside this module; the flag
    // keeps the handle's count as it is, so nothing is to be freed.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(anchor.cast()),
            &raw mut module,
        )
        .ok()?;
    }
    let mut buf = vec![0u16; 32 * 1024];
    // SAFETY: the buffer is ours and its length is passed with it.
    let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    path.parent().map(PathBuf::from)
}

/// the settings beside the dll, read again each time: an update that
/// rewrites them shows at once.
fn config() -> Option<Config> {
    let path = own_folder()?.join(FILE_NAME);
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() > MAX_SIZE as u64 {
        return None;
    }
    Config::parse(&std::fs::read_to_string(path).ok()?).ok()
}

/// `text` as a string Explorer owns and frees.
fn shell_string(text: &str) -> Result<PWSTR> {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is nul terminated and outlives the call; SHStrDupW
    // copies it into memory the caller frees with CoTaskMemFree.
    unsafe { SHStrDupW(PCWSTR(wide.as_ptr())) }
}

/// the file system paths of the picked items.
fn picked(items: &IShellItemArray) -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: plain COM calls on a live array Explorer handed over.
    let count = unsafe { items.GetCount() }.unwrap_or(0).min(256);
    for i in 0..count {
        // SAFETY: `i` is below the count the array gave.
        let Ok(item) = (unsafe { items.GetItemAt(i) }) else {
            continue;
        };
        // SAFETY: a live item; the name it returns is ours to free.
        let Ok(name) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
            continue;
        };
        // SAFETY: a nul terminated string from GetDisplayName, freed once.
        unsafe {
            if let Ok(path) = name.to_string() {
                out.push(path);
            }
            CoTaskMemFree(Some(name.0.cast()));
        }
    }
    out
}

#[implement(IExplorerCommand)]
struct MenuEntry;

impl IExplorerCommand_Impl for MenuEntry_Impl {
    fn GetTitle(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        let config = config().ok_or(E_FAIL)?;
        shell_string(&config.title)
    }

    fn GetIcon(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        let config = config().ok_or(E_FAIL)?;
        if config.icon.is_empty() {
            return Err(E_NOTIMPL.into());
        }
        shell_string(&config.icon)
    }

    fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        let config = config().ok_or(E_FAIL)?;
        Ok(GUID::try_from(config.clsid.as_str()).unwrap_or_default())
    }

    fn GetState(&self, _items: Ref<IShellItemArray>, _slow_ok: BOOL) -> Result<u32> {
        Ok(SHOWN)
    }

    fn Invoke(&self, items: Ref<IShellItemArray>, _bind: Ref<IBindCtx>) -> Result<()> {
        let config = config().ok_or(E_FAIL)?;
        let items = items.ok()?;
        for path in picked(items) {
            // started and let go: the menu must not wait on it
            Command::new(&config.program)
                .args(config.args_for(&path))
                .spawn()
                .map_err(|_| windows_core::Error::from(E_FAIL))?;
        }
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(PLAIN)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if object.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked non null above; COM wants it cleared on failure.
        unsafe { *object = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let entry: IExplorerCommand = MenuEntry.into();
        // SAFETY: `iid` and `object` come from COM's caller as they are.
        unsafe { entry.query(iid, object) }.ok()
    }

    fn LockServer(&self, _lock: BOOL) -> Result<()> {
        Ok(())
    }
}

/// COM asks for the class factory of the entry's class.
///
/// # Safety
///
/// called by COM with valid pointers for `clsid`, `iid` and `out`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || clsid.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non null above.
    unsafe { *out = std::ptr::null_mut() };
    let Some(config) = config() else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    // SAFETY: checked non null above; COM passes a live GUID.
    let asked = unsafe { *clsid };
    if GUID::try_from(config.clsid.as_str()).ok() != Some(asked) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = Factory.into();
    // SAFETY: `iid` and `out` are COM's own, checked non null.
    unsafe { factory.query(iid, out) }
}

/// the dll stays loaded while dllhost runs; Explorer starts a new one.
#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
