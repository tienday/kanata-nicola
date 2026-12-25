//! Windows: reads the IME state of the focused window (docs/design.md, the implementation of IME sync for each OS).
//!
//! The IME is asked with `WM_IME_CONTROL` (`IMC_GETOPENSTATUS`, then `IMC_GETCONVERSIONMODE` if it is open), sent to
//! the IME window (`ImmGetDefaultIMEWnd`) of the window that has the keyboard focus in the foreground window. This
//! works across processes, whereas `ImmGetOpenStatus` and the like read only the windows of the calling thread.
//! NICOLA is ON when the IME is open in a kana mode ([`crate::imm`]).
//!
//! The IME does not tell other processes of its changes, so the state is read every `--poll-ms`, and at once when
//! the foreground window changes (a WinEvent hook on `EVENT_SYSTEM_FOREGROUND`), so that a switch of windows is
//! followed before the next key. When the state cannot be read ([`Why`]), nothing is sent: the layer stays.
//!
//! The NICOLA toggle key of the prebuilt configuration files (kbd/) stays: kanata switches its layer at once, and
//! the key goes on to the IME, which switches too. If the IME does not, kanata is made to follow it ([`Follow`]).
//!
//! kanata does not see the keys released on another desktop (the lock screen, the Ctrl+Alt+Del screen, a UAC
//! prompt), and goes on taking them as held: Win of Win+L, Ctrl and Alt of Ctrl+Alt+Del. When the input comes back to
//! the desktop of this process (a WinEvent hook on `EVENT_SYSTEM_DESKTOPSWITCH`), kanata is asked to release them
//! ([`DesktopReturn`], [`Kanata::release_all`]).
//!
//! Only Win32 functions that have long been in Windows are called (user32, imm32 and kernel32). The way the IME
//! state is read, though, is not in Microsoft's documentation: it documents `WM_IME_CONTROL` for the IME windows of
//! an application's own, and the requests that read the state are only in immdev.h of the Windows SDK. This relies
//! on the compatibility of IMM32, and is what an update of Windows could break: the log would then show the IME as
//! unreadable, or as closed whatever its state.

use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_TIMEOUT, HANDLE, HWND,
    SYSTEMTIME,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK, WINEVENTPROC};
use windows_sys::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, MsgWaitForMultipleObjectsEx,
    PeekMessageW, SendMessageTimeoutW, TranslateMessage, EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND,
    GUITHREADINFO, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SMTO_ABORTIFHUNG, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_IME_CONTROL,
};

use crate::imm::{Follow, Ime, Send, Why};
use crate::kanata::{ConnLog, Kanata, RETRY};
use crate::Res;

// Defaults of the options of Windows (the help shows them from here).
const DEFAULT_POLL_MS: u64 = 100;

/// The options of Windows.
pub struct Opts {
    poll: Duration,
}

impl Default for Opts {
    fn default() -> Self {
        Self { poll: Duration::from_millis(DEFAULT_POLL_MS) }
    }
}

/// The lines of the help for the options of Windows.
pub fn usage() -> String {
    format!(
        "  --poll-ms <n>       interval for reading the IME state, which sends no notification of its changes
                      (default {DEFAULT_POLL_MS}; it is also read when the foreground window changes)
"
    )
}

/// Takes `flag` if it is an option of Windows (`val` gives its value).
pub fn parse_option(o: &mut Opts, flag: &str, val: &mut dyn FnMut() -> Result<String, String>) -> Res<bool> {
    match flag {
        "--poll-ms" => {
            let ms: u64 = val()?.parse().map_err(|e| format!("--poll-ms: {e}"))?;
            if ms == 0 {
                return Err("--poll-ms: must be at least 1".into());
            }
            o.poll = Duration::from_millis(ms);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The requests of `WM_IME_CONTROL` that read the state, as immdev.h of the Windows SDK defines them (they are not in
/// the Win32 metadata that windows-sys is generated from).
const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;

/// How long to wait for the answer of a window: it answers at once unless it is busy. A hung one is not waited for.
const ANSWER_TIMEOUT_MS: u32 = 100;

/// The named mutex of the nicola-imesync of this session.
const INSTANCE_MUTEX: &str = r"Local\kanata-nicola-imesync";

pub fn run(o: &crate::Opts) -> Res<()> {
    // One per session: two would both switch kanata's layer. Not for --dry-run, which sends nothing, so that it can
    // run next to the one in use (to see what it reads).
    let _instance = if o.dry_run { None } else { Some(hold_mutex(INSTANCE_MUTEX)?) };
    if !watch(EVENT_SYSTEM_FOREGROUND, Some(on_foreground)) {
        log_err!(
            "note: cannot watch the foreground window (SetWinEventHook failed); reading every {} ms only",
            o.os.poll.as_millis()
        );
    }
    let home = this_desktop();
    let mut desktop = DesktopReturn::new(input_desktop() == home);
    if home.is_none() || !watch(EVENT_SYSTEM_DESKTOPSWITCH, Some(on_desktop_switch)) {
        log_err!("note: cannot watch the switches of the desktop; after the lock screen, kanata may take keys as held");
    }
    let mut kanata = Kanata::new(o.port, [&o.on_layer, &o.off_layer]);
    let mut conn_log = ConnLog::new(o.port);
    let mut follow = Follow::default();
    let mut next_connect = Instant::now();
    let mut names = ProcessNames::default();
    let mut last: Option<(Ime, Option<String>)> = None;
    let mut cause = "start";
    loop {
        let (ime, foreground) = read_ime();
        let want = ime.wants_nicola().map(|on| if on { o.on_layer.as_str() } else { o.off_layer.as_str() });
        // The process of the foreground window, only with --dry-run: in the log of the one in use, it would record
        // which applications the user used, and when.
        let state = (ime, o.dry_run.then(|| names.of(foreground.pid)));
        if last.as_ref() != Some(&state) {
            let process = state.1.as_ref().map(|name| format!("{name}: ")).unwrap_or_default();
            log!("{process}{ime} -> {}  (by {cause})", want.unwrap_or("keeping the layer"));
            last = Some(state);
        }
        if !o.dry_run {
            conn_log.check(&kanata);
            if !kanata.connected() && Instant::now() >= next_connect {
                // Not more often: a failure takes up to the connection's time-out, and nothing is read meanwhile.
                next_connect = Instant::now() + RETRY;
                match kanata.connect() {
                    Ok(true) => {
                        conn_log.connected();
                        follow.new_connection();
                    }
                    Ok(false) => {}
                    Err(e) => conn_log.failed(&*e),
                }
            }
            if kanata.connected() {
                if let Err(e) = follow_ime(&mut kanata, &mut follow, want, foreground.window) {
                    conn_log.failed(&*e);
                }
            }
        }
        cause = wait(Instant::now() + o.os.poll);
        if cause == "desktop" && desktop.switched(input_desktop() == home) && !o.dry_run && kanata.connected() {
            match kanata.release_all() {
                Ok(()) => log!("back on this desktop: asked kanata to release the keys that it takes as held"),
                Err(e) => conn_log.failed(&*e),
            }
        }
    }
}

/// Sends kanata `want`, the layer of the IME state read in the foreground window `window`, when [`Follow`] says so;
/// otherwise sends a layer again that kanata did not report ([`Kanata::confirm`]). A layer sent takes the place of
/// that one.
fn follow_ime<'a>(kanata: &mut Kanata, follow: &mut Follow<'a>, want: Option<&'a str>, window: usize) -> Res<()> {
    let now = Instant::now();
    let Some(want) = want else {
        follow.unknown(window);
        return kanata.confirm(now);
    };
    let layer = kanata.layer();
    match follow.decide(want, window, layer.as_deref(), now) {
        None => kanata.confirm(now),
        Some(why) => {
            if why == Send::Correct {
                log!(
                    "kanata switched to {} itself, and the IME did not follow; layer {want}",
                    layer.as_deref().unwrap_or("?")
                );
            }
            kanata.send(want)
        }
    }
}

/// The foreground window, in which the IME state of the focused window is read.
struct Foreground {
    /// Its handle, as a number that tells windows apart (0 if there is none): not that of the focused window
    /// ([`Follow::window`] says why).
    window: usize,
    /// Its process (0 if there is none).
    pid: u32,
}

/// Reads the IME state of the focused window.
fn read_ime() -> (Ime, Foreground) {
    // SAFETY: the calls fill only what is given to them here. A window may close meanwhile; the calls then fail.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.is_null() {
            return (Ime::Unreadable(Why::NoForeground), Foreground { window: 0, pid: 0 });
        }
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(foreground, &mut pid);
        let read_in = Foreground { window: foreground as usize, pid };
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let focus = if GetGUIThreadInfo(thread, &mut info) != 0 && !info.hwndFocus.is_null() {
            info.hwndFocus
        } else {
            foreground
        };
        let ime_window = ImmGetDefaultIMEWnd(focus);
        if ime_window.is_null() {
            return (Ime::Unreadable(Why::NoIme), read_in);
        }
        let ime = match ask(ime_window, IMC_GETOPENSTATUS) {
            Err(why) => Ime::Unreadable(why),
            Ok(0) => Ime::Closed,
            // The mode matters only while the IME is open: one message less while it is closed.
            Ok(_) => match ask(ime_window, IMC_GETCONVERSIONMODE) {
                Ok(mode) => Ime::Open(mode as u32),
                Err(why) => Ime::Unreadable(why),
            },
        };
        (ime, read_in)
    }
}

/// The answer of an IME window to `request` of `WM_IME_CONTROL`.
fn ask(ime_window: HWND, request: usize) -> Result<usize, Why> {
    let mut answer = 0;
    // SAFETY: answer is ours to fill; a window handle that is no longer valid makes the call fail. The error code is
    // cleared first: the call does not always set it when it fails (its documentation).
    let sent = unsafe {
        SetLastError(0);
        SendMessageTimeoutW(ime_window, WM_IME_CONTROL, request, 0, SMTO_ABORTIFHUNG, ANSWER_TIMEOUT_MS, &mut answer)
    };
    if sent != 0 {
        return Ok(answer);
    }
    Err(match unsafe { GetLastError() } {
        ERROR_ACCESS_DENIED => Why::Denied,
        ERROR_TIMEOUT => Why::NoAnswer,
        code => Why::Error(code),
    })
}

/// Set by the WinEvent hook when the foreground window changes; [`wait`] returns then.
static FOREGROUND_CHANGED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    FOREGROUND_CHANGED.store(true, Ordering::Relaxed);
}

/// Set by the WinEvent hook when the input switches to another desktop or back; [`wait`] returns then.
static DESKTOP_SWITCHED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_desktop_switch(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    DESKTOP_SWITCHED.store(true, Ordering::Relaxed);
}

/// Hooks the WinEvent `event` with `callback`, for as long as the process runs: out of context, so the
/// notifications come in this thread's messages, which [`wait`] handles. Whether it could.
fn watch(event: u32, callback: WINEVENTPROC) -> bool {
    // SAFETY: the callbacks are functions, which live as long as the process.
    let hook = unsafe {
        SetWinEventHook(event, event, null_mut(), callback, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
    };
    !hook.is_null()
}

/// Waits until `deadline`, a switch of the desktop or a change of the foreground window, handling this thread's
/// messages meanwhile (the notifications of the hooks come with them). What ended the wait, for the log.
fn wait(deadline: Instant) -> &'static str {
    loop {
        let mut msg = MSG::default();
        // SAFETY: msg is ours to fill.
        while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // The desktop first: kanata is to release the keys before anything else is done.
        if DESKTOP_SWITCHED.swap(false, Ordering::Relaxed) {
            return "desktop";
        }
        if FOREGROUND_CHANGED.swap(false, Ordering::Relaxed) {
            return "foreground";
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return "poll";
        }
        // Whole milliseconds, rounded up, so that it does not wake before the deadline and spin.
        let ms = u32::try_from(left.as_micros().div_ceil(1000)).unwrap_or(u32::MAX);
        // SAFETY: no handles to wait for.
        unsafe { MsgWaitForMultipleObjectsEx(0, null(), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
    }
}

/// Whether the input has come back to the desktop of this process, as the switches of the desktop tell.
struct DesktopReturn {
    /// The input was on another desktop at the last switch, or at start.
    away: bool,
}

impl DesktopReturn {
    /// Starts with the input on the desktop of this process (`here`) or not: started while it is on another one (the
    /// password screen of the lock, say), the return from there is one too.
    fn new(here: bool) -> Self {
        Self { away: !here }
    }

    /// After a switch, the input is on the desktop of this process (`here`) or not: whether it came back from
    /// another one. After Win+L it comes back twice: for the time of the lock screen, and unlocked.
    fn switched(&mut self, here: bool) -> bool {
        let back = self.away && here;
        self.away = !here;
        back
    }
}

/// The name of the desktop of this process (of its thread), or None if it cannot be read.
fn this_desktop() -> Option<String> {
    // SAFETY: the desktop of this thread is not to be closed.
    desktop_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) })
}

/// The name of the desktop that has the input ("Default", the user's), or None if this process cannot open it
/// (that of the lock screen and the Ctrl+Alt+Del screen, "Winlogon", is denied to it).
fn input_desktop() -> Option<String> {
    // SAFETY: the desktop opened here is closed here.
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return None;
        }
        let name = desktop_name(desktop);
        CloseDesktop(desktop);
        name
    }
}

/// The name of `desktop`, or None if it cannot be read.
fn desktop_name(desktop: HDESK) -> Option<String> {
    let mut name = [0u16; 256];
    let mut needed = 0;
    // SAFETY: name and needed are ours to fill, and the size given is that of name; a desktop handle that is not
    // valid makes the call fail.
    let read = unsafe {
        GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr().cast(), size_of_val(&name) as u32, &mut needed)
    };
    if read == 0 {
        return None;
    }
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..len]))
}

/// Holds the named mutex `name` for as long as the process runs. An error if another process holds it.
fn hold_mutex(name: &str) -> Res<HANDLE> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: wide is a NUL-terminated string that outlives the call.
    let (handle, error) = unsafe { (CreateMutexW(null(), 0, wide.as_ptr()), GetLastError()) };
    let running = "another nicola-imesync is running in this session";
    if handle.is_null() {
        // That of an administrator's process cannot be opened by a process with the usual rights.
        if error == ERROR_ACCESS_DENIED {
            return Err(format!("{running} (as administrator)").into());
        }
        return Err(format!("cannot create the mutex {name}: error {error}").into());
    }
    if error == ERROR_ALREADY_EXISTS {
        // SAFETY: the handle is ours, and not used again.
        unsafe { CloseHandle(handle) };
        return Err(running.into());
    }
    Ok(handle)
}

/// The names of the processes of the foreground window (for --dry-run), looked up when the process changes.
#[derive(Default)]
struct ProcessNames {
    pid: u32,
    name: String,
}

impl ProcessNames {
    fn of(&mut self, pid: u32) -> String {
        if pid != self.pid || self.name.is_empty() {
            self.pid = pid;
            self.name = process_name(pid);
        }
        self.name.clone()
    }
}

/// The name of process `pid` (that of its program, without .exe).
fn process_name(pid: u32) -> String {
    if pid == 0 {
        return "-".into();
    }
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    // SAFETY: path and len are ours to fill; the process handle is closed here.
    let found = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        !process.is_null() && {
            let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len) != 0;
            CloseHandle(process);
            found
        }
    };
    if !found {
        return format!("pid {pid}");
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    Path::new(&path).file_stem().map_or_else(|| path.clone(), |stem| stem.to_string_lossy().into_owned())
}

/// The local time that a line of the log starts with: `2026-12-23 16:02:33.638 `.
pub fn local_time() -> String {
    let mut t = SYSTEMTIME::default();
    // SAFETY: t is ours to fill.
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} ",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// Prints to the terminal that started it, if any (`--help`, `--dry-run`). As a program of the Windows subsystem, it
/// has no console of its own (so that no window opens when it is started from a task or Explorer): its output goes
/// to where it is redirected, and otherwise nowhere unless it attaches to the console of the terminal: for stdout
/// and stderr that have nothing (one of them may be redirected).
pub fn attach_console() {
    // SAFETY: no arguments to check; it fails harmlessly without a terminal.
    unsafe {
        let (out, err) = (GetStdHandle(STD_OUTPUT_HANDLE), GetStdHandle(STD_ERROR_HANDLE));
        if (out.is_null() || err.is_null()) && AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            // Attaching gives the console to a redirected one too, unless the handles were given when the process
            // was created (cmd does not give them to a program of the Windows subsystem): its redirection is kept.
            for (id, handle) in [(STD_OUTPUT_HANDLE, out), (STD_ERROR_HANDLE, err)] {
                if !handle.is_null() {
                    SetStdHandle(id, handle);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::CloseHandle;

    use super::{hold_mutex, input_desktop, local_time, parse_option, read_ime, this_desktop, DesktopReturn, Opts};

    #[test]
    fn kana_mode_bit_is_that_of_the_sdk() {
        assert_eq!(crate::imm::IME_CMODE_NATIVE, windows_sys::Win32::UI::Input::Ime::IME_CMODE_NATIVE);
    }

    #[test]
    fn poll_interval_option() {
        let parse = |value: &str| {
            let mut o = Opts::default();
            let value = value.to_string();
            parse_option(&mut o, "--poll-ms", &mut || Ok(value.clone())).map(|taken| (taken, o.poll))
        };
        assert_eq!(parse("50").unwrap(), (true, Duration::from_millis(50)));
        assert!(parse("0").is_err());
        assert!(parse("x").is_err());
        let mut o = Opts::default();
        assert!(!parse_option(&mut o, "--im", &mut || Ok("mozc".into())).unwrap(), "not an option of Windows");
    }

    /// A second nicola-imesync in the session is refused; once the first ends, another can start.
    #[test]
    fn one_instance_per_session() {
        let name = format!(r"Local\kanata-nicola-imesync-test-{}", std::process::id());
        let first = hold_mutex(&name).unwrap();
        let refused = hold_mutex(&name).unwrap_err().to_string();
        assert_eq!(refused, "another nicola-imesync is running in this session");
        // SAFETY: the handles are the test's own.
        unsafe { CloseHandle(first) };
        let again = hold_mutex(&name).unwrap();
        unsafe { CloseHandle(again) };
    }

    #[test]
    fn local_time_of_a_log_line() {
        let t = local_time();
        let shape: String = t.chars().map(|c| if c.is_ascii_digit() { '9' } else { c }).collect();
        assert_eq!(shape, "9999-99-99 99:99:99.999 ");
    }

    /// The calls work (whatever the foreground window is: the state cannot be known here).
    #[test]
    fn reads_the_ime_state_of_the_foreground_window() {
        let (ime, foreground) = read_ime();
        eprintln!("{ime} (foreground window {:#x}, pid {})", foreground.window, foreground.pid);
    }

    /// kanata is asked to release the keys once each time the input comes back from another desktop, not at a switch
    /// that does not leave this one, nor while it is away. Started away, the first return is one too.
    #[test]
    fn return_to_this_desktop() {
        let mut d = DesktopReturn::new(true);
        assert!(!d.switched(true), "never away");
        // Win+L: away, back for the time of the lock screen, away for the password, back unlocked.
        let lock = [false, true, false, true].map(|here| d.switched(here));
        assert_eq!(lock, [false, true, false, true]);
        // Away, and still away at the next switch (from the Ctrl+Alt+Del screen to a UAC prompt, say).
        assert!(!d.switched(false));
        assert!(!d.switched(false));
        assert!(d.switched(true));
        assert!(!d.switched(true), "already back");
        // Started on the password screen of the lock: its first switch is the return.
        assert!(DesktopReturn::new(false).switched(true), "started away");
    }

    /// The name of the desktop of this thread can be read (the input may be on another one when the test runs).
    #[test]
    fn reads_the_names_of_the_desktops() {
        let home = this_desktop();
        assert!(home.is_some());
        eprintln!("this desktop {home:?}, the input's {:?}", input_desktop());
    }
}
