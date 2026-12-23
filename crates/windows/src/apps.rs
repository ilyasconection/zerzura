use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{HSTRING, Interface, Owned, PCWSTR, PWSTR, w};
use zerzura_core::files::leads_to_zerzura;
use zerzura_core::mode::is_zerzura;
use zerzura_core::platform::{Apps, Launch};
use zerzura_core::program::{Running, paths_in};
use zerzura_core::{Error, ErrorKind, Result};

use crate::rules::{self, Target};
use crate::{Desktop, admin, input};

impl Apps for Desktop {
    fn started(&self, pid: u32) -> Option<u64> {
        let process = unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
        start_of(*process)
    }
    fn launch(&self, launch: &Launch) -> Result<Option<u32>> {
        let app = name_in(launch)?;
        let folder = working_folder(launch.cwd.as_deref())?;
        let target = rules::target(app);
        let what = match target {
            Target::Address if !launch.args.is_empty() => {
                return Err(invalid("A web address takes no arguments. Nothing was opened. Put everything in the address itself."));
            }
            Target::RelativePath => {
                return Err(invalid(format!(
                    "{app} is not a full path. Nothing was started. Give the whole path, from the drive letter on."
                )));
            }
            Target::Address => {
                let scheme = rules::scheme(app);
                if scheme == "file" {
                    return Err(invalid("Give the path itself instead of a file: address. Nothing was opened."));
                }
                // The shell knows more addresses that lead to files than these. Only real ones are registered.
                if !rules::is_store_app(app) && !registered_scheme(&scheme) {
                    let message = format!("No app on this computer opens {scheme}: addresses. Nothing was opened.");
                    return Err(Error::new(ErrorKind::Unsupported, message));
                }
                app.to_owned()
            }
            Target::FullPath => {
                // Asks for the entry itself: Store apps have one in the PATH that cannot be opened as a file.
                if Path::new(app).symlink_metadata().is_err() {
                    return Err(Error::new(ErrorKind::NotFound, format!("{app} does not exist. Nothing was started.")));
                }
                app.to_owned()
            }
            // Never left to the shell: it would look in the working folder first, where a download can wait under the same name.
            Target::Name => find_named(app).ok_or_else(|| nothing_called(app))?,
        };
        if target == Target::Address {
            bring_forward();
            return open(&what, "", &folder);
        }
        let shortcut = if rules::is_shortcut(&what) { Some(follow(&what)?) } else { None };
        // A full path was looked at before it came here, but not where a name or a shortcut leads.
        let leads_there = |text: &str| paths_in(text, &folder).iter().any(|path| leads_to_zerzura(path));
        let hides_it = |shortcut: &Shortcut| is_zerzura(&shortcut.file) || leads_there(&shortcut.file) || leads_there(&shortcut.args);
        if leads_to_zerzura(Path::new(&what)) || shortcut.as_ref().is_some_and(hides_it) {
            let message = format!("{app} leads to Zerzura itself, which only the user may start. Nothing was started.");
            return Err(Error::new(ErrorKind::Denied, message));
        }
        if shortcut.as_ref().is_some_and(|shortcut| shortcut.as_administrator) {
            return Err(needs_administrator(&what));
        }
        let leads_to = shortcut.as_ref().map_or(&what, |shortcut| &shortcut.file);
        if rules::opens_as_administrator(leads_to) {
            return Err(needs_administrator(&what));
        }
        let program = rules::is_program(leads_to);
        // Not only for names that end in .bat: a shortcut can lead to a batch file.
        if !program && rules::batch_would_misread(&launch.args) {
            return Err(invalid(
                "Only a program itself can take signs such as & and % in its arguments: a batch file, or a shortcut to one, would run them \
                 as commands. Nothing was started. Leave those signs out, or start the .exe file.",
            ));
        }
        let args = rules::arguments(&launch.args);
        bring_forward();
        match &shortcut {
            Some(shortcut) if program => {
                let args = format!("{} {args}", shortcut.args);
                let own_folder = Path::new(&shortcut.folder);
                let folder = if launch.cwd.is_none() && own_folder.is_absolute() && own_folder.is_dir() { own_folder } else { &folder };
                start_program(leads_to, args.trim(), folder).map(Some)
            }
            None if program => start_program(&what, &args, &folder).map(Some),
            _ => open(&what, &args, &folder),
        }
    }
}

/// Only programs, and a bare name only means one that administrators put there: what runs with these rights must not be
/// for others to choose.
pub fn launch_as_administrator(launch: &Launch) -> Result<Option<u32>> {
    let app = name_in(launch)?;
    let folder = launch.cwd.as_deref().map_or_else(|| Ok(admin::system_folder()), |folder| working_folder(Some(folder)))?;
    let program = match rules::target(app) {
        Target::FullPath if Path::new(app).symlink_metadata().is_ok() => app.to_owned(),
        Target::FullPath => return Err(Error::new(ErrorKind::NotFound, format!("{app} does not exist. Nothing was started."))),
        Target::Name => find_among_closed(app).ok_or_else(|| {
            let message = format!("Windows has no program called {app}. Nothing was started. With admin, give the full path of others.");
            Error::new(ErrorKind::NotFound, message)
        })?,
        _ => String::new(),
    };
    if !rules::is_program(&program) {
        return Err(invalid(format!(
            "Only a program can start with administrator rights, and {app} is none. Nothing was started. Start the program that opens it, \
             such as msiexec.exe, mmc.exe or cmd.exe, and give the file in its arguments."
        )));
    }
    let leads_there = |text: &str| paths_in(text, &folder).iter().any(|path| leads_to_zerzura(path));
    if leads_to_zerzura(Path::new(&program)) || launch.args.iter().any(|arg| leads_there(arg)) {
        return Err(Error::new(
            ErrorKind::Denied,
            format!("{app} leads to Zerzura itself, which only the user may start. Nothing was started."),
        ));
    }
    bring_forward();
    start_program(&program, &rules::arguments(&launch.args), &folder).map(Some)
}

fn name_in(launch: &Launch) -> Result<&str> {
    let app = launch.app.trim();
    if app.is_empty() || app.contains(['\0', '"']) || launch.args.iter().any(|arg| arg.contains('\0')) {
        return Err(invalid("The name of the app is empty or has a sign that no name can have. Nothing was started."));
    }
    Ok(app)
}

/// Not in the PATH, which every program of the user can change.
fn find_among_closed(name: &str) -> Option<String> {
    let file = if rules::is_program(name) { name.to_owned() } else { format!("{name}.exe") };
    let system = admin::system_folder();
    let windows = system.parent().map(Path::to_path_buf);
    let folders = [Some(system.clone()), windows, Some(system.join("wbem")), Some(system.join(r"WindowsPowerShell\v1.0"))];
    let found = folders.into_iter().flatten().map(|folder| folder.join(&file)).find(|path| path.is_file());
    found.map(|path| path.to_string_lossy().into_owned()).or_else(|| registered_program(&file, &[HKEY_LOCAL_MACHINE]))
}

/// Lets the new window open in front instead of blinking in the taskbar.
pub fn bring_forward() {
    input::claim_last_input();
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Invalid, message)
}

/// Without a wish it is the user's own folder, as for programs started from the Start menu.
fn working_folder(wanted: Option<&Path>) -> Result<PathBuf> {
    match wanted {
        Some(folder) if folder.is_absolute() && folder.is_dir() => Ok(PathBuf::from(rules::everyday_path(&folder.to_string_lossy()))),
        Some(folder) => {
            let message = format!("The working folder {} does not exist or is not a full path. Nothing was started.", folder.display());
            Err(Error::new(ErrorKind::NotFound, message))
        }
        None => Ok(std::env::home_dir().filter(|home| home.is_dir()).unwrap_or_else(|| PathBuf::from("C:\\"))),
    }
}

/// Looks where Windows looks for a bare name, except in the working folder and in Zerzura's own.
fn find_named(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders: Vec<PathBuf> = std::env::split_paths(&path).filter(|folder| folder.is_absolute()).collect();
    let within = |file: &str| {
        let mut places = folders.iter().map(|folder| folder.join(file));
        places.find(|place| place.symlink_metadata().is_ok_and(|found| !found.is_dir())).map(|found| found.to_string_lossy().into_owned())
    };
    if name.contains('.')
        && let Some(found) = within(name).or_else(|| registered_program(name, &EVERYWHERE))
    {
        return Some(found);
    }
    let program = format!("{name}.exe");
    let others = || ["com", "bat", "cmd", "msc"].iter().find_map(|extension| within(&format!("{name}.{extension}")));
    within(&program).or_else(|| registered_program(&program, &EVERYWHERE)).or_else(others)
}

const EVERYWHERE: [HKEY; 2] = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE];

/// Many installers do not extend the PATH but register their program here.
fn registered_program(file: &str, places: &[HKEY]) -> Option<String> {
    let key = HSTRING::from(format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{file}"));
    places.iter().find_map(|root| {
        let mut path = [0u16; 1024];
        let mut size = size_of_val(&path) as u32;
        // Also takes a value with %variables% in it, and fills them in.
        let read =
            unsafe { RegGetValueW(*root, &key, PCWSTR::null(), RRF_RT_REG_SZ, None, Some(path.as_mut_ptr().cast()), Some(&mut size)) };
        let path = text(&path).trim_matches('"').to_owned();
        (read == ERROR_SUCCESS && rules::is_program(&path) && Path::new(&path).symlink_metadata().is_ok()).then_some(path)
    })
}

/// Every app that opens addresses of its own, such as `mailto:`, says so here.
fn registered_scheme(scheme: &str) -> bool {
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, &HSTRING::from(scheme), w!("URL Protocol"), RRF_RT_ANY, None, None, None) }.is_ok()
}

struct Shortcut {
    /// Empty when it leads to something that is not a file, such as a Store app.
    file: String,
    args: String,
    folder: String,
    as_administrator: bool,
}

/// Where a shortcut leads. Programs are then started directly, because the shell would show the question for
/// administrator rights for some of them.
fn follow(path: &str) -> Result<Shortcut> {
    let file = HSTRING::from(rules::everyday_path(path));
    let read = move || unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&file, STGM_READ)?;
        let flags = link.cast::<IShellLinkDataList>()?.GetFlags()?;
        let mut buffer = vec![0u16; 32_768];
        // For these, Windows Installer decides what is started, and the path only leads to a picture.
        let installer = flags & SLDF_HAS_DARWINID.0 as u32 != 0;
        let target = if installer || link.GetPath(&mut buffer, std::ptr::null_mut(), 0).is_err() { String::new() } else { text(&buffer) };
        buffer.fill(0);
        link.GetArguments(&mut buffer)?;
        let args = text(&buffer);
        buffer.fill(0);
        link.GetWorkingDirectory(&mut buffer)?;
        Ok(Shortcut { file: target, args, folder: text(&buffer), as_administrator: flags & SLDF_RUNAS_USER.0 as u32 != 0 })
    };
    on_shell_thread(path, read)?
        .map_err(|error| crate::refused(&format!("The shortcut {path} cannot be read. Nothing was started."), error))
}

/// Unlike the shell, this never shows the question for administrator rights: Windows just refuses.
fn start_program(program: &str, args: &str, folder: &Path) -> Result<u32> {
    let program = rules::everyday_path(program);
    let line = format!("\"{program}\" {args}");
    let mut line: Vec<u16> = line.trim_end().encode_utf16().chain([0]).collect();
    if line.len() > 32_767 {
        return Err(invalid("The arguments are longer than Windows allows. Nothing was started."));
    }
    let start = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESHOWWINDOW,
        wShowWindow: SW_SHOWNORMAL.0 as u16,
        ..Default::default()
    };
    let mut started = PROCESS_INFORMATION::default();
    // A console program needs a console of its own to be visible. Programs with windows ignore the flag.
    unsafe {
        CreateProcessW(
            &HSTRING::from(&program),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NEW_CONSOLE,
            None,
            &HSTRING::from(folder),
            &start,
            &mut started,
        )
    }
    .map_err(|error| not_started(&program, error))?;
    let _handles = unsafe { (Owned::new(started.hProcess), Owned::new(started.hThread)) };
    Ok(started.dwProcessId)
}

/// Documents, web addresses and everything else that Windows knows how to open.
fn open(what: &str, args: &str, folder: &Path) -> Result<Option<u32>> {
    let file = HSTRING::from(rules::everyday_path(what));
    let parameters = HSTRING::from(args);
    let folder = HSTRING::from(folder);
    let open = move || unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: if parameters.is_empty() { PCWSTR::null() } else { PCWSTR(parameters.as_ptr()) },
            lpDirectory: PCWSTR(folder.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map(|()| {
            let process = Owned::new(info.hProcess);
            if process.is_invalid() { None } else { Some(GetProcessId(*process)).filter(|pid| *pid != 0) }
        })
    };
    on_shell_thread(what, open)?.map_err(|error| not_started(what, error))
}

/// Some shell extensions only work on a thread set up like this, and the caller's may be set up differently.
/// Does not wait forever: Windows may be asking the user something first.
fn on_shell_thread<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let (done, result) = std::sync::mpsc::channel();
    drop(on_new_shell_thread(move || done.send(work())));
    result.recv_timeout(Duration::from_secs(20)).map_err(|_| {
        let message =
            format!("Windows is not done with {what} yet. It may be asking the user something. Look at the screen before trying again.");
        Error::new(ErrorKind::Timeout, message)
    })
}

pub fn on_new_shell_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    std::thread::spawn(move || {
        let ready = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let done = work();
        if ready.is_ok() {
            unsafe { CoUninitialize() };
        }
        done
    })
}

fn nothing_called(what: &str) -> Error {
    let message =
        format!("There is no app or file called {what}. Nothing was started. Give the full path, or open it from the Start menu.");
    Error::new(ErrorKind::NotFound, message)
}

fn needs_administrator(what: &str) -> Error {
    let message = format!(
        "{what} only starts with administrator rights, which Zerzura does not ask for here. Nothing was started. Ask the user to start it, or \
         use admin if they allowed that."
    );
    Error::new(ErrorKind::Denied, message)
}

fn not_started(what: &str, error: windows::core::Error) -> Error {
    let is = |code: WIN32_ERROR| error.code() == code.to_hresult();
    if is(ERROR_ELEVATION_REQUIRED) || is(ERROR_CANCELLED) {
        return needs_administrator(what);
    }
    if is(ERROR_FILE_NOT_FOUND) || is(ERROR_PATH_NOT_FOUND) {
        return nothing_called(what);
    }
    if is(ERROR_NO_ASSOCIATION) {
        let message =
            format!("Windows has no app set for opening {what}. Nothing was opened. Start the app itself with this file as its argument.");
        return Error::new(ErrorKind::Unsupported, message);
    }
    crate::refused(&format!("{what} was not started."), error)
}

/// The text up to the first zero.
pub fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// The program file name, such as `chrome.exe`.
pub fn program_name(pid: u32) -> Option<String> {
    let process = unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
    program_file(*process)?.rsplit('\\').next().map(str::to_owned)
}

pub fn program_path(pid: u32) -> Option<PathBuf> {
    let process = unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
    program_file(*process).map(PathBuf::from)
}

/// The full path of a running program.
pub fn program_file(process: HANDLE) -> Option<String> {
    image_of(process).ok().map(|path| String::from_utf16_lossy(&path))
}

/// The same as Windows has it, which need not be valid text.
pub fn image_of(process: HANDLE) -> windows::core::Result<Vec<u16>> {
    let mut path = vec![0u16; 32 * 1024];
    let mut length = path.len() as u32;
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length)? };
    path.truncate(length as usize);
    Ok(path)
}

/// Whether this program is Zerzura: the one that is running now, or any other copy, such as the one that asks for the
/// mode while the server is off.
pub fn is_ours(pid: u32) -> bool {
    runs_zerzura(pid) == Some(true)
}

fn start_of(process: HANDLE) -> Option<u64> {
    let [mut started, mut ended, mut in_system, mut in_program] = [FILETIME::default(); 4];
    unsafe { GetProcessTimes(process, &mut started, &mut ended, &mut in_system, &mut in_program) }.ok()?;
    Some(u64::from(started.dwHighDateTime) << 32 | u64::from(started.dwLowDateTime))
}

/// The same, or `None` when Windows does not tell.
pub fn runs_zerzura(pid: u32) -> Option<bool> {
    static KNOWN: LazyLock<Running> = LazyLock::new(Running::default);
    if pid == std::process::id() {
        return Some(true);
    }
    let process = unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
    let started = start_of(*process)?;
    KNOWN.is_zerzura(pid, started, || program_file(*process).map(PathBuf::from))
}

/// Whether Windows keeps our input away from this process. It does so without an error, so this has to be asked first.
pub fn outranks_us(pid: u32) -> bool {
    static OWN: OnceLock<u32> = OnceLock::new();
    let own = *OWN.get_or_init(|| rank(unsafe { GetCurrentProcess() }).unwrap_or(SECURITY_MEDIUM));
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(process) => {
            let process = unsafe { Owned::new(process) };
            // Not even being allowed to ask is how a program with more rights answers.
            rank(*process).map_or(true, |rank| rank > own)
        }
        Err(error) => error.code() == ERROR_ACCESS_DENIED.to_hresult(),
    }
}

pub const SECURITY_MEDIUM: u32 = 0x2000;

fn rank(process: HANDLE) -> windows::core::Result<u32> {
    rank_of(*admin::token_of(process, TOKEN_QUERY)?)
}

/// How far these rights go.
pub fn rank_of(token: HANDLE) -> windows::core::Result<u32> {
    // Room for the label and the identifier it points to, aligned for the pointer inside.
    let mut label = [0u64; 16];
    unsafe {
        let mut used = 0;
        let size = size_of_val(&label) as u32;
        GetTokenInformation(token, TokenIntegrityLevel, Some(label.as_mut_ptr().cast::<c_void>()), size, &mut used)?;
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let parts = u32::from(*GetSidSubAuthorityCount(sid));
        Ok(*GetSidSubAuthority(sid, parts.saturating_sub(1)))
    }
}
