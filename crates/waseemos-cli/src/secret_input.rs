//! Read a secret from the terminal without echoing it to scrollback.
//!
//! Restores the original console/terminal mode on every exit path (including
//! panics) via an RAII guard. Line editing and Ctrl+C handling remain enabled so
//! backspace and interrupt behave normally.

use std::io::{self, Write};

#[cfg(windows)]
mod platform {
    use std::io;
    const STD_INPUT_HANDLE: isize = -10;
    const ENABLE_ECHO_INPUT: u32 = 0x0004;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn GetConsoleMode(hConsoleHandle: isize, lpMode: *mut u32) -> i32;
        fn SetConsoleMode(hConsoleHandle: isize, dwMode: u32) -> i32;
    }

    pub struct NoEcho {
        handle: isize,
        original: u32,
    }

    impl NoEcho {
        pub fn enable() -> io::Result<Self> {
            // STD_INPUT_HANDLE cast to u32 (-10 as u32 == 0xFFFFFFF6).
            let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE as u32) };
            if handle == 0 || handle == -1 {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "no console input handle (piped stdin cannot suppress echo)",
                ));
            }
            let mut original = 0u32;
            if unsafe { GetConsoleMode(handle, &mut original) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { SetConsoleMode(handle, original & !ENABLE_ECHO_INPUT) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle, original })
        }
    }

    impl Drop for NoEcho {
        fn drop(&mut self) {
            unsafe {
                SetConsoleMode(self.handle, self.original);
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::io;

    pub struct NoEcho {
        fd: i32,
        original: libc::termios,
    }

    impl NoEcho {
        pub fn enable() -> io::Result<Self> {
            let fd = libc::STDIN_FILENO;
            let mut original: libc::termios = unsafe { std::mem::zeroed() };
            if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut masked = original;
            masked.c_lflag &= !libc::ECHO;
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &masked) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { fd, original })
        }
    }

    impl Drop for NoEcho {
        fn drop(&mut self) {
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
            }
        }
    }
}

/// Read one line from stdin with terminal echo disabled.
///
/// If stdin is not a terminal (e.g. piped input), echo suppression is skipped
/// and the line is read normally — never failing an automated/scripted setup.
pub fn read_secret_line(prompt: &str) -> io::Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let is_tty = io::IsTerminal::is_terminal(&io::stdin());
    let _guard = if is_tty {
        platform::NoEcho::enable().ok()
    } else {
        None
    };
    let mut input = String::new();
    if io::stdin().read_line(&mut input)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Onboarding cancelled by user",
        ));
    }
    // Print a newline because the terminal did not echo the user's Enter key.
    if is_tty && _guard.is_some() {
        println!();
    }
    Ok(input.trim().to_string())
}
