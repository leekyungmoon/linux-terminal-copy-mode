//! The process the terminal started. It stays in place as the terminal's
//! own child while the relay does the work in a session of its own.
//!
//! Terminals look at their child and at the foreground process group of
//! their pseudo-terminal: GNOME Terminal, for one, warns before closing a
//! tab when the foreground group is not the child it started. Behind the
//! relay the terminal can no longer see what the shell is running, so the
//! anchor shows it: while a program runs in the shell, a helper process in
//! a group of its own is put in the foreground; at the prompt the anchor
//! itself is. The relay reads the terminal from outside this session, which
//! is why it may read whichever group is in the foreground.

use std::ffi::{CString, OsString};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::io::RawFd;

use crate::config::Config;
use crate::relay::{self, Setup, MSG_BUSY, MSG_FAILED, MSG_IDLE, MSG_STARTED};
use crate::sys;

fn command(args: Vec<OsString>) -> Vec<CString> {
    let mut argv: Vec<CString> = args.into_iter().filter_map(|a| CString::new(a.into_vec()).ok()).collect();
    if argv.is_empty() {
        let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        argv.push(CString::new(shell.into_vec()).unwrap_or_else(|_| CString::new("/bin/sh").unwrap()));
    }
    argv
}

/// Run the command on the terminal as it is, without the relay.
fn direct(argv: &[CString], login: bool, tty: Option<&CString>) -> i32 {
    // The shell start-up files must not try to wrap again.
    match tty {
        Some(path) => std::env::set_var("COPYMODE_TTY", path.to_string_lossy().as_ref()),
        None => std::env::set_var("COPYMODE_TTY", "none"),
    }
    let err = sys::exec(argv, login);
    eprintln!("copymode: {}: {err}", argv[0].to_string_lossy());
    127
}

/// The helper: a process group of its own that stands in the foreground
/// while the shell is busy. It passes window-size changes on to the relay
/// and ends when the anchor does.
fn helper(life: RawFd, relay: libc::pid_t) -> ! {
    unsafe { libc::setpgid(0, 0) };
    let sig = sys::signal_pipe(&[libc::SIGWINCH]).unwrap_or(-1);
    loop {
        let mut fds = [
            libc::pollfd { fd: life, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: sig, events: libc::POLLIN, revents: 0 },
        ];
        if sys::poll(&mut fds, -1).is_err() || fds[0].revents != 0 {
            unsafe { libc::_exit(0) };
        }
        if fds[1].revents != 0 {
            let mut buf = [0u8; 16];
            let _ = sys::read(sig, &mut buf);
            sys::kill(relay, libc::SIGWINCH);
        }
    }
}

pub fn run(args: Vec<OsString>, login: bool) -> i32 {
    let argv = command(args);
    let disabled = std::env::var_os("COPYMODE_DISABLE").map_or(false, |v| !v.is_empty() && v != "0");
    if disabled || !sys::isatty(0) || !sys::isatty(1) {
        return direct(&argv, login, None);
    }
    let Some(tty_path) = sys::ttyname(0) else { return direct(&argv, login, None) };
    let Some(termios) = sys::get_termios(0) else { return direct(&argv, login, Some(&tty_path)) };
    let cfg = Config::load();
    let (Ok((ctl_r, ctl_w)), Ok((life_r, life_w))) = (sys::pipe(), sys::pipe()) else {
        return direct(&argv, login, Some(&tty_path));
    };
    let leader = unsafe { libc::getsid(0) == libc::getpid() };

    let relay_pid = match sys::fork() {
        Err(_) => return direct(&argv, login, Some(&tty_path)),
        Ok(0) => {
            sys::close(ctl_r);
            sys::close(life_w);
            // A session of its own: the terminal is not this process's
            // controlling terminal, so job control never stops its reads.
            unsafe { libc::setsid() };
            let setup = Setup { argv: argv.clone(), login, tty_path: tty_path.clone(), termios, ctl: ctl_w, life: life_r };
            std::process::exit(relay::run(setup, cfg));
        }
        Ok(pid) => pid,
    };
    sys::close(ctl_w);

    let sig = sys::signal_pipe(&[libc::SIGWINCH, libc::SIGHUP, libc::SIGTERM, libc::SIGCHLD, libc::SIGCONT]).unwrap_or(-1);
    for s in [libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU] {
        sys::ignore_signal(s);
    }
    let helper_pid = if leader {
        match sys::fork() {
            Ok(0) => {
                sys::close(ctl_r);
                sys::close(life_w);
                helper(life_r, relay_pid)
            }
            Ok(pid) => {
                unsafe { libc::setpgid(pid, pid) };
                Some(pid)
            }
            Err(_) => None,
        }
    } else {
        None
    };
    sys::close(life_r);

    let me = unsafe { libc::getpid() };
    let foreground = |pgrp: libc::pid_t| unsafe {
        libc::tcsetpgrp(0, pgrp);
    };
    let mut started = false;
    let mut ctl = ctl_r;
    let status = 'wait: loop {
        let mut fds = [
            libc::pollfd { fd: sig, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: ctl, events: libc::POLLIN, revents: 0 },
        ];
        if sys::poll(&mut fds, -1).is_err() {
            continue;
        }
        if fds[1].revents != 0 {
            let mut buf = [0u8; 64];
            match sys::read(ctl, &mut buf) {
                Ok(n) if n > 0 => {
                    for &message in &buf[..n] {
                        match message {
                            MSG_STARTED => started = true,
                            MSG_FAILED => {
                                // The relay never touched the terminal: run
                                // the command here instead.
                                let mut status = 0;
                                unsafe { libc::waitpid(relay_pid, &mut status, 0) };
                                if let Some(pid) = helper_pid {
                                    sys::kill(pid, libc::SIGTERM);
                                }
                                sys::close(life_w);
                                return direct(&argv, login, Some(&tty_path));
                            }
                            MSG_BUSY => {
                                if let Some(pid) = helper_pid {
                                    foreground(pid);
                                }
                            }
                            MSG_IDLE => {
                                if helper_pid.is_some() {
                                    foreground(me);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // The relay closed its end: it is ending. Stop watching.
                _ => {
                    sys::close(ctl);
                    ctl = -1;
                }
            }
        }
        if fds[0].revents != 0 {
            let mut buf = [0u8; 64];
            let n = sys::read(sig, &mut buf).unwrap_or(0);
            for &s in &buf[..n] {
                match s as libc::c_int {
                    libc::SIGCHLD => {
                        while let Some((pid, code)) = sys::reap() {
                            if pid == relay_pid {
                                break 'wait code;
                            }
                        }
                    }
                    s @ (libc::SIGWINCH | libc::SIGHUP | libc::SIGTERM | libc::SIGCONT) => sys::kill(relay_pid, s),
                    _ => {}
                }
            }
        }
    };
    // The relay is gone. Leave the terminal as it was found.
    if helper_pid.is_some() {
        foreground(me);
    }
    if let Some(pid) = helper_pid {
        sys::kill(pid, libc::SIGTERM);
    }
    if started {
        sys::set_termios(0, &termios);
    }
    status
}
