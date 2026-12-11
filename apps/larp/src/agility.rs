//! Microsoft's Agility SDK runtime for the host device.
//!
//! The D3D12 loader reads two data exports of the program,
//! `D3D12SDKVersion` and `D3D12SDKPath`, and loads that version's
//! `D3D12Core.dll` (and `d3d12SDKLayers.dll`, the debug layer of the same
//! version) from the path, relative to the program, in place of the
//! system's. `build.rs` exports them. The layer needs it for buffer views
//! by byte offset (`larp_gpu` `byteviews`): the system's runtime of
//! Windows 11 24H2 has no `ID3D12Device15`.
//!
//! With the exports and no such folder the loader makes no device, so the
//! two files (the package `Microsoft.Direct3D.D3D12` on nuget.org, its
//! `build/native/bin/x64`; both redistributable) go into `D3D12\` beside
//! `larp.exe`. vkd3d-proton reads neither export.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

/// The version of the runtime in `D3D12\` (`D3D12_SDK_VERSION` of package
/// 1.620.2), or what [`choose`] puts in its place before Direct3D 12 is
/// loaded. (An atomic: the same bytes as a `u32`, in memory that can be
/// written.)
#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKVersion: AtomicU32 = AtomicU32::new(620);

/// What [`choose`] selected, for the log line once logging is set up
/// ([`log_choice`]): the owner sees which runtime the run used.
static CHOSEN: OnceLock<String> = OnceLock::new();

/// The runtime [`pick`] chooses: the Agility SDK file beside the program,
/// or Windows' own `D3D12Core.dll`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Runtime {
    /// The Agility SDK in `D3D12\`, by its SDK version.
    Agility(u32),
    /// Windows' own runtime, asking for the SDK version it exports.
    Windows(u32),
}

impl Runtime {
    /// The version `D3D12SDKVersion` is set to.
    fn version(self) -> u32 {
        match self {
            Runtime::Agility(v) | Runtime::Windows(v) => v,
        }
    }
}

/// Which runtime a start uses, from `LARP_AGILITY`, whether an Agility SDK
/// `D3D12\D3D12Core.dll` is beside the program (and its version), and
/// Windows' own SDK version (`os`, asked for only where it is used):
///
/// - `LARP_AGILITY=0`: Windows' own runtime, so a device removal that goes
///   with the Agility SDK's runtime can be told from one that does not.
///   Buffer views are then made by element (that runtime has no
///   `ID3D12Device15`).
/// - no `D3D12\D3D12Core.dll` beside the program: Windows' own, in place
///   of a loader that makes no device.
/// - a `D3D12Core.dll` that is no Agility SDK runtime: Windows' own.
/// - a `D3D12Core.dll` there of any version: that version (asking for 620
///   of a 1.618 or 1.614 file makes Windows refuse Direct3D 12 altogether,
///   0x887E0003).
///
/// Where the requested version is at or below Windows' own, the loader
/// keeps the system runtime: that is how `LARP_AGILITY=0` leaves the
/// `D3D12\` folder unused.
fn pick(off: bool, beside: Option<Option<u32>>, os: impl FnOnce() -> u32) -> (Runtime, &'static str) {
    match (off, beside) {
        (true, _) => (Runtime::Windows(os()), "LARP_AGILITY=0"),
        (false, None) => (Runtime::Windows(os()), "no D3D12\\D3D12Core.dll beside larp.exe"),
        (false, Some(None)) => (Runtime::Windows(os()), "D3D12\\D3D12Core.dll is no Agility SDK runtime"),
        (false, Some(Some(v))) => (Runtime::Agility(v), "the version of D3D12\\D3D12Core.dll"),
    }
}

/// Windows reads [`D3D12SDKVersion`] when `d3d12.dll` is loaded; `build.rs`
/// has that load wait for its first use, so this, first thing in `main`,
/// sets the version Windows reads. The choice is printed here (before the
/// log exists) and logged by [`log_choice`] once it does.
pub fn choose() {
    let off = std::env::var("LARP_AGILITY").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "system"));
    let core = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("D3D12").join("D3D12Core.dll")));
    let bytes = core.as_ref().and_then(|c| std::fs::read(c).ok());
    let (runtime, why) = pick(off, bytes.as_deref().map(agility_version), os_runtime);
    D3D12SDKVersion.store(runtime.version(), Ordering::Relaxed);
    let line = match runtime {
        Runtime::Agility(v) => format!("D3D12 runtime: Agility SDK {v} from D3D12\\D3D12Core.dll beside larp.exe ({why})"),
        Runtime::Windows(v) => format!("D3D12 runtime: Windows' own, asking for SDK version {v} ({why})"),
    };
    eprintln!("{line}");
    let _ = CHOSEN.set(line);
}

/// The runtime [`choose`] picked, in the log (the owner sees which one ran;
/// with `LARP_AGILITY=0` it says whether the Agility SDK was left alone).
pub fn log_choice() {
    if let Some(line) = CHOSEN.get() {
        tracing::info!("{line}");
    }
}

/// The Agility SDK version of a `D3D12Core.dll` (its file version is
/// `1.<sdk>.<patch>.0`, e.g. 1.620.2.0): from its `VS_FIXEDFILEINFO`.
fn agility_version(dll: &[u8]) -> Option<u32> {
    let signature = 0xFEEF_04BD_u32.to_le_bytes();
    let at = dll.windows(4).position(|w| w == signature)?;
    let most = u32::from_le_bytes(dll.get(at + 8..at + 12)?.try_into().ok()?);
    let (major, minor) = (most >> 16, most & 0xffff);
    (major == 1 && minor >= 600).then_some(minor)
}

/// The version Windows' own runtime exports (System32's `D3D12Core.dll`);
/// asking for it, or less, keeps that runtime. 4 (the first Agility SDK's)
/// where the file is missing or unreadable.
fn os_runtime() -> u32 {
    let system = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into());
    std::fs::read(system.join("System32").join("D3D12Core.dll"))
        .ok()
        .and_then(|dll| exported_sdk_version(&dll))
        // Wine's own exports the name as code, not as the version.
        .filter(|v| (4..10_000).contains(v))
        .unwrap_or(4)
}

/// The `D3D12SDKVersion` a `D3D12Core.dll` exports (a PE32+ data export).
fn exported_sdk_version(dll: &[u8]) -> Option<u32> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(dll.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(dll.get(at..at + 4)?.try_into().ok()?));
    let pe = u32_at(0x3c)? as usize;
    (dll.get(pe..pe + 4)? == b"PE\0\0").then_some(())?;
    let sections = usize::from(u16_at(pe + 6)?);
    let optional = pe + 24;
    let table = optional + usize::from(u16_at(pe + 20)?);
    // PE32+ only: the export directory is the first data directory, at 112.
    (u16_at(optional)? == 0x20b).then_some(())?;
    let offset = |rva: u32| -> Option<usize> {
        (0..sections).find_map(|i| {
            let s = table + i * 40;
            let (size, va, raw_size, raw) = (u32_at(s + 8)?, u32_at(s + 12)?, u32_at(s + 16)?, u32_at(s + 20)?);
            (va <= rva && rva < va + size.max(raw_size)).then(|| (rva - va + raw) as usize)
        })
    };
    let exports = offset(u32_at(optional + 112)?)?;
    // NumberOfNames, AddressOfFunctions, AddressOfNames, AddressOfNameOrdinals.
    let count = u32_at(exports + 24)? as usize;
    let functions_at = offset(u32_at(exports + 28)?)?;
    let names_at = offset(u32_at(exports + 32)?)?;
    let ordinals_at = offset(u32_at(exports + 36)?)?;
    (0..count).find_map(|i| {
        let name = offset(u32_at(names_at + 4 * i)?)?;
        if dll.get(name..name + 16)? != b"D3D12SDKVersion\0" {
            return None;
        }
        let ordinal = usize::from(u16_at(ordinals_at + 2 * i)?);
        u32_at(offset(u32_at(functions_at + 4 * ordinal)?)?)
    })
}

/// A pointer to a constant string, as the export is declared in C
/// (`const char*`).
#[repr(transparent)]
pub struct Path(*const u8);
// SAFETY: it points to a constant.
unsafe impl Sync for Path {}

#[unsafe(no_mangle)]
#[used]
pub static D3D12SDKPath: Path = Path(c".\\D3D12\\".as_ptr().cast());

#[cfg(test)]
mod tests {
    use super::*;

    /// A file version `1.<sdk>.2.0` as `VS_FIXEDFILEINFO` holds it.
    fn fixed(major: u32, minor: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 32];
        bytes.extend_from_slice(&0xFEEF_04BD_u32.to_le_bytes());
        bytes.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
        bytes.extend_from_slice(&((major << 16) | minor).to_le_bytes());
        bytes.extend_from_slice(&0x0002_0000_u32.to_le_bytes());
        bytes
    }

    #[test]
    fn agility_runtimes_are_read_by_their_file_version() {
        assert_eq!(agility_version(&fixed(1, 620)), Some(620));
        assert_eq!(agility_version(&fixed(1, 614)), Some(614));
    }

    #[test]
    fn a_system_file_version_is_no_agility_runtime() {
        assert_eq!(agility_version(&fixed(10, 0)), None);
        assert_eq!(agility_version(b"no version here"), None);
    }

    #[test]
    fn a_file_that_is_no_pe_exports_no_version() {
        assert_eq!(exported_sdk_version(&[0u8; 256]), None);
        assert_eq!(exported_sdk_version(b"MZ"), None);
    }

    /// `LARP_AGILITY=0` runs on Windows' own runtime and never reads the
    /// file beside the program for its version, even when one is there.
    #[test]
    fn the_off_switch_picks_the_system_runtime() {
        assert_eq!(pick(true, Some(Some(620)), || 610), (Runtime::Windows(610), "LARP_AGILITY=0"));
        assert_eq!(pick(true, None, || 610), (Runtime::Windows(610), "LARP_AGILITY=0"));
    }

    #[test]
    fn an_agility_runtime_beside_the_program_is_the_default() {
        // The OS version is not asked for at all where the file decides.
        let never = || panic!("Windows' SDK version must not be read when the Agility SDK is used");
        assert_eq!(pick(false, Some(Some(620)), never), (Runtime::Agility(620), "the version of D3D12\\D3D12Core.dll"));
        assert_eq!(pick(false, Some(Some(614)), never), (Runtime::Agility(614), "the version of D3D12\\D3D12Core.dll"));
    }

    #[test]
    fn no_usable_file_beside_the_program_keeps_windows_own_runtime() {
        assert_eq!(pick(false, None, || 610), (Runtime::Windows(610), "no D3D12\\D3D12Core.dll beside larp.exe"));
        assert_eq!(
            pick(false, Some(None), || 610),
            (Runtime::Windows(610), "D3D12\\D3D12Core.dll is no Agility SDK runtime")
        );
    }

    #[test]
    fn the_chosen_version_is_what_the_export_holds() {
        assert_eq!(Runtime::Agility(620).version(), 620);
        assert_eq!(Runtime::Windows(610).version(), 610);
    }
}