//! Thin wrappers over the system calls the relay needs: terminals,
//! pseudo-terminals, processes, signals and polling.

use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::io::RawFd;
use std::sync::atomic::{AtomicI32, Ordering};

pub fn isatty(fd: RawFd) -> bool {
    unsafe { libc::isatty(fd) == 1 }
}

/// The device behind a terminal descriptor, like `/dev/pts/3`.
pub fn ttyname(fd: RawFd) -> Option<CString> {
    let mut buf = [0 as libc::c_char; 256];
    if unsafe { libc::ttyname_r(fd, buf.as_mut_ptr(), buf.len()) } != 0 {
        return None;
    }
    Some(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_owned())
}

pub fn get_winsize(fd: RawFd) -> Option<libc::winsize> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    (unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0).then_some(ws)
}

pub fn set_winsize(fd: RawFd, ws: &libc::winsize) -> bool {
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, ws) == 0 }
}

pub fn get_termios(fd: RawFd) -> Option<libc::termios> {
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    (unsafe { libc::tcgetattr(fd, &mut t) } == 0).then_some(t)
}

pub fn set_termios(fd: RawFd, t: &libc::termios) -> bool {
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, t) == 0 }
}

/// Raw mode: every byte typed is passed on as it is.
pub fn raw(t: &libc::termios) -> libc::termios {
    let mut r = *t;
    unsafe { libc::cfmakeraw(&mut r) };
    r.c_cc[libc::VMIN] = 1;
    r.c_cc[libc::VTIME] = 0;
    r
}

pub fn set_nonblocking(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

pub fn set_cloexec(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

pub fn close(fd: RawFd) {
    if fd >= 0 {
        unsafe { libc::close(fd) };
    }
}

pub fn pipe() -> io::Result<(RawFd, RawFd)> {
    let mut fds = [0 as RawFd; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    set_cloexec(fds[0]);
    set_cloexec(fds[1]);
    Ok((fds[0], fds[1]))
}

/// Open a terminal device for reading and writing without blocking and
/// without making it the controlling terminal.
pub fn open_tty(path: &CStr) -> io::Result<RawFd> {
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

/// A new pseudo-terminal: the master descriptor and the name of the slave.
pub fn open_pty() -> io::Result<(RawFd, CString)> {
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        if master < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::grantpt(master) != 0 || libc::unlockpt(master) != 0 {
            let err = io::Error::last_os_error();
            libc::close(master);
            return Err(err);
        }
        let name = libc::ptsname(master);
        if name.is_null() {
            let err = io::Error::last_os_error();
            libc::close(master);
            return Err(err);
        }
        let name = CStr::from_ptr(name).to_owned();
        set_cloexec(master);
        Ok((master, name))
    }
}

/// Read without blocking. `Ok(0)` is end of file; `WouldBlock` means there
/// is nothing now.
pub fn read(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

pub fn write(fd: RawFd, buf: &[u8]) -> io::Result<usize> {
    loop {
        let n = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// Write everything, waiting for the descriptor when it is full, for at most
/// `millis`. Returns whether all of it went out.
pub fn write_all(fd: RawFd, mut buf: &[u8], millis: i32) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(millis.max(0) as u64);
    while !buf.is_empty() {
        match write(fd, buf) {
            Ok(n) => buf = &buf[n..],
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                let left = deadline.saturating_duration_since(std::time::Instant::now()).as_millis() as i32;
                if left <= 0 {
                    return false;
                }
                let mut fds = [libc::pollfd { fd, events: libc::POLLOUT, revents: 0 }];
                let _ = poll(&mut fds, left);
            }
            Err(_) => return false,
        }
    }
    true
}

/// Wait for events; `Ok(0)` on a timeout or when a signal interrupted.
pub fn poll(fds: &mut [libc::pollfd], timeout: i32) -> io::Result<usize> {
    let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
    if n >= 0 {
        return Ok(n as usize);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::Interrupted {
        Ok(0)
    } else {
        Err(err)
    }
}

// --- signals ----------------------------------------------------------------

static SIGNAL_PIPE: AtomicI32 = AtomicI32::new(-1);

#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe fn errno_location() -> *mut libc::c_int {
    libc::__errno_location()
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
unsafe fn errno_location() -> *mut libc::c_int {
    libc::__error()
}

extern "C" fn on_signal(sig: libc::c_int) {
    // Only async-signal-safe calls here: remember errno, write one byte.
    unsafe {
        let saved = *errno_location();
        let fd = SIGNAL_PIPE.load(Ordering::Relaxed);
        if fd >= 0 {
            let byte = sig as u8;
            libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
        }
        *errno_location() = saved;
    }
}

/// Deliver `signals` as bytes on a pipe; returns its read end.
pub fn signal_pipe(signals: &[libc::c_int]) -> io::Result<RawFd> {
    let (r, w) = pipe()?;
    set_nonblocking(r);
    set_nonblocking(w);
    SIGNAL_PIPE.store(w, Ordering::Relaxed);
    for &sig in signals {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(sig, &action, std::ptr::null_mut());
        }
    }
    Ok(r)
}

pub fn ignore_signal(sig: libc::c_int) {
    unsafe { libc::signal(sig, libc::SIG_IGN) };
}

/// Signals a program started from a terminal expects at their defaults.
const CHILD_SIGNALS: [libc::c_int; 13] = [
    libc::SIGPIPE,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTSTP,
    libc::SIGTTIN,
    libc::SIGTTOU,
    libc::SIGHUP,
    libc::SIGTERM,
    libc::SIGCHLD,
    libc::SIGWINCH,
    libc::SIGCONT,
    libc::SIGUSR1,
    libc::SIGUSR2,
];

unsafe fn reset_signals() {
    for sig in CHILD_SIGNALS {
        libc::signal(sig, libc::SIG_DFL);
    }
    let mut set: libc::sigset_t = std::mem::zeroed();
    libc::sigemptyset(&mut set);
    libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
}

// --- processes --------------------------------------------------------------

pub fn fork() -> io::Result<libc::pid_t> {
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(pid)
    }
}

/// `argv[0]` for a login shell is the program's name after a dash.
fn login_name(program: &CStr) -> CString {
    let bytes = program.to_bytes();
    let base = bytes.rsplit(|b| *b == b'/').next().unwrap_or(bytes);
    let mut name = Vec::with_capacity(base.len() + 1);
    name.push(b'-');
    name.extend_from_slice(base);
    CString::new(name).unwrap_or_else(|_| program.to_owned())
}

fn exec_vectors(argv: &[CString], login: bool) -> (CString, Vec<CString>) {
    let program = argv[0].clone();
    let mut args = argv.to_vec();
    if login {
        args[0] = login_name(&program);
    }
    (program, args)
}

/// Replace this process with `argv`. Returns only if that failed.
pub fn exec(argv: &[CString], login: bool) -> io::Error {
    let (program, args) = exec_vectors(argv, login);
    let mut ptrs: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    unsafe {
        reset_signals();
        libc::execvp(program.as_ptr(), ptrs.as_ptr());
    }
    io::Error::last_os_error()
}

/// Start `argv` as the leader of a new session on the pseudo-terminal
/// `slave`, as a terminal emulator starts a shell.
pub fn spawn_on_pty(
    argv: &[CString],
    login: bool,
    slave: &CStr,
    termios: &libc::termios,
    winsize: &libc::winsize,
) -> io::Result<libc::pid_t> {
    // Everything the child needs is prepared first: after fork it only
    // makes system calls.
    let (program, args) = exec_vectors(argv, login);
    let mut ptrs: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    let pid = fork()?;
    if pid != 0 {
        return Ok(pid);
    }
    unsafe {
        libc::setsid();
        let fd = libc::open(slave.as_ptr(), libc::O_RDWR);
        if fd < 0 {
            libc::_exit(126);
        }
        libc::ioctl(fd, libc::TIOCSCTTY as _, 0);
        libc::tcsetattr(fd, libc::TCSANOW, termios);
        libc::ioctl(fd, libc::TIOCSWINSZ, winsize);
        libc::dup2(fd, 0);
        libc::dup2(fd, 1);
        libc::dup2(fd, 2);
        if fd > 2 {
            libc::close(fd);
        }
        reset_signals();
        libc::execvp(program.as_ptr(), ptrs.as_ptr());
        let message = b"copymode: cannot run the command\r\n";
        libc::write(2, message.as_ptr() as *const libc::c_void, message.len());
        libc::_exit(127);
    }
}

/// Reap any child that has ended: `(pid, exit code)`, the code being 128
/// plus the signal for a child a signal ended.
pub fn reap() -> Option<(libc::pid_t, i32)> {
    let mut status = 0;
    let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
    if pid <= 0 {
        return None;
    }
    let code = if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        return Some((0, 0));
    };
    Some((pid, code))
}

/// The process group in the foreground of the terminal behind `fd`.
pub fn foreground(fd: RawFd) -> Option<libc::pid_t> {
    let pgrp = unsafe { libc::tcgetpgrp(fd) };
    (pgrp > 0).then_some(pgrp)
}

/// The short name of a process, like `zsh` or `tmux: client`.
#[cfg(target_os = "linux")]
pub fn process_name(pid: libc::pid_t) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(name.trim_end().to_string())
}

#[cfg(target_os = "macos")]
pub fn process_name(pid: libc::pid_t) -> Option<String> {
    let mut buf = [0u8; 256];
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn process_name(_pid: libc::pid_t) -> Option<String> {
    None
}

pub fn kill(pid: libc::pid_t, sig: libc::c_int) {
    unsafe { libc::kill(pid, sig) };
}
