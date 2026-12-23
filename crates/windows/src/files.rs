use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::*;
use windows::core::{GUID, HSTRING};
use zerzura_core::platform::{FileId, Files, UserFolder};

use crate::Desktop;

impl Files for Desktop {
    fn user_folder(&self, folder: UserFolder) -> io::Result<Option<PathBuf>> {
        known_folder(match folder {
            UserFolder::Desktop => &FOLDERID_Desktop,
            UserFolder::Documents => &FOLDERID_Documents,
            UserFolder::Downloads => &FOLDERID_Downloads,
            UserFolder::Pictures => &FOLDERID_Pictures,
            UserFolder::Videos => &FOLDERID_Videos,
            UserFolder::Music => &FOLDERID_Music,
        })
        .map(Some)
    }

    fn startup_folders(&self) -> io::Result<Vec<PathBuf>> {
        let (apps, documents) = (known_folder(&FOLDERID_RoamingAppData)?.join("Microsoft"), known_folder(&FOLDERID_Documents)?);
        Ok(vec![
            known_folder(&FOLDERID_Startup)?,
            known_folder(&FOLDERID_CommonStartup)?,
            // Excel and Word trust what is in these, macros included, and PowerShell runs its profile.
            apps.join(r"Excel\XLSTART"),
            apps.join(r"Word\Startup"),
            documents.join("WindowsPowerShell"),
            documents.join("PowerShell"),
        ])
    }

    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        file_id(path)
    }

    fn free_space(&self, folder: &Path) -> io::Result<u64> {
        let mut free = 0;
        // For the network it has to end with a backslash.
        unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder.join("").as_path()), Some(&mut free), None, None) }.map_err(system)?;
        Ok(free)
    }

    /// Windows also keeps what else belongs to the file, such as the note that it came from the internet.
    fn copy_file(&self, from: &Path, source: FileId, to: &Path, go_on: &mut dyn FnMut() -> bool) -> io::Result<()> {
        let mut copying = Copying { from, source, is_source: None, go_on };
        let data = (&raw mut copying).cast_const().cast::<c_void>();
        let copied =
            unsafe { CopyFileExW(&HSTRING::from(from), &HSTRING::from(to), Some(progress), Some(data), None, COPY_FILE_FAIL_IF_EXISTS) };
        let is_source = match copying.is_source {
            // Windows said nothing on the way.
            None if copied.is_ok() => self.file_id(from)? == source,
            known => known.unwrap_or(true),
        };
        if is_source { copied.map_err(system) } else { Err(io::ErrorKind::StaleNetworkFileHandle.into()) }
    }

    fn rename_file(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let mut how = MOVE_FILE_FLAGS::default();
        if replace {
            how = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
            // So far the new contents may only be in memory, and after this the old ones are gone.
            match OpenOptions::new().write(true).open(from) {
                Ok(file) => file.sync_all()?,
                Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => return Err(io::ErrorKind::ResourceBusy.into()),
                // The copy of a read-only file cannot be opened for this.
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
                Err(e) => return Err(e),
            }
        }
        unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), how) }.map_err(system)
    }
}

pub(crate) fn file_id(path: &Path) -> io::Result<FileId> {
    // Without asking for access, this also works while another program keeps the file to itself, and a file
    // that is only online stays there.
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let file = OpenOptions::new().access_mode(0).share_mode(share.0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(path)?;
    number(HANDLE(file.as_raw_handle()), path)
}

fn is_told(number: u128) -> bool {
    number != 0 && number != u128::from(u64::MAX) && number != u128::MAX
}

fn short_number(handle: HANDLE) -> io::Result<FileId> {
    let mut about = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut about) }.map_err(system)?;
    let number = (u128::from(about.nFileIndexHigh) << 32) | u128::from(about.nFileIndexLow);
    Ok(FileId { disk: about.dwVolumeSerialNumber.into(), number })
}

fn long_number(handle: HANDLE) -> Option<FileId> {
    let mut about = FILE_ID_INFO::default();
    let size = size_of::<FILE_ID_INFO>() as u32;
    unsafe { GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut about).cast(), size) }.ok()?;
    let number = u128::from_le_bytes(about.FileId.Identifier);
    is_told(number).then_some(FileId { disk: about.VolumeSerialNumber, number })
}

/// Tells an open file apart from all others, and fails when Windows has no number for it. The longer one comes first,
/// because on some disks two files can have the same short one.
pub(crate) fn exact_id(file: &File) -> io::Result<FileId> {
    let handle = HANDLE(file.as_raw_handle());
    match long_number(handle) {
        Some(id) => Ok(id),
        None => short_number(handle).and_then(|id| if is_told(id.number) { Ok(id) } else { Err(io::ErrorKind::Unsupported.into()) }),
    }
}

/// Tells an open file apart from all others. `path` is only needed for disks that number nothing.
fn number(handle: HANDLE, path: &Path) -> io::Result<FileId> {
    // First the short one: it is the same for a local path and for one through the network.
    let short = short_number(handle)?;
    if is_told(short.number) {
        return Ok(short);
    }
    if let Some(long) = long_number(handle) {
        return Ok(FileId { disk: short.disk, number: long.number });
    }
    // There the path without links has to do.
    let mut real = vec![0; 33_000];
    let length = unsafe { GetFinalPathNameByHandleW(handle, &mut real, FILE_NAME_NORMALIZED) } as usize;
    let known = real.get(..length).filter(|real| !real.is_empty()).map(String::from_utf16_lossy);
    let mut hasher = DefaultHasher::new();
    known.unwrap_or_else(|| path.to_string_lossy().into_owned()).to_lowercase().hash(&mut hasher);
    Ok(FileId { disk: u64::MAX, number: hasher.finish().into() })
}

/// A copy that Windows is making.
struct Copying<'a> {
    from: &'a Path,
    source: FileId,
    /// Whether Windows opened the file that was meant. Known from the first call on, before anything is copied.
    is_source: Option<bool>,
    go_on: &'a mut dyn FnMut() -> bool,
}

impl Copying<'_> {
    fn goes_on(&mut self, opened: HANDLE) -> bool {
        let is_source = || number(opened, self.from).is_ok_and(|id| id == self.source);
        *self.is_source.get_or_insert_with(is_source) && (self.go_on)()
    }
}

/// Called by Windows for every piece of a copy. `data` leads to the [`Copying`].
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn progress(
    _size: i64,
    _copied: i64,
    _stream_size: i64,
    _stream_copied: i64,
    _stream: u32,
    _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    from: HANDLE,
    _to: HANDLE,
    data: *const c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    let copying = unsafe { &mut *data.cast_mut().cast::<Copying>() };
    // A panic cannot pass through Windows.
    if catch_unwind(AssertUnwindSafe(|| copying.goes_on(from))).unwrap_or(false) { PROGRESS_CONTINUE } else { PROGRESS_CANCEL }
}

/// Also when the folder does not exist.
pub(crate) fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).map_err(system)?;
        let text = path.to_hstring();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(text.to_os_string()))
    }
}

/// Keeps the reason in a form the core understands.
fn system(error: windows::core::Error) -> io::Error {
    match WIN32_ERROR::from_error(&error) {
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) => io::Error::new(io::ErrorKind::ResourceBusy, error),
        Some(code) => io::Error::from_raw_os_error(code.0 as i32),
        None => io::Error::other(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_goes_on_only_after_a_yes_and_from_the_right_file() {
        let (yes, no) = (Some(true), Some(false));
        for (is_source, answer, expected) in [
            (yes, yes, PROGRESS_CONTINUE),
            (yes, no, PROGRESS_CANCEL),
            (yes, None, PROGRESS_CANCEL),
            (no, yes, PROGRESS_CANCEL),
            // No file is open here, so it cannot be the right one.
            (None, yes, PROGRESS_CANCEL),
        ] {
            let go_on = &mut || answer.expect("a panic, for this test");
            let mut copying = Copying { from: Path::new("a"), source: FileId { disk: 0, number: 0 }, is_source, go_on };
            let (reason, none) = (CALLBACK_CHUNK_FINISHED, HANDLE::default());
            assert_eq!(unsafe { progress(0, 0, 0, 0, 1, reason, none, none, (&raw mut copying).cast_const().cast()) }, expected);
        }
    }
}
