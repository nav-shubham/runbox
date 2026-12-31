#[cfg(windows)]
mod win {
    use std::io::{self, Write};
    use windows_sys::Win32::System::Console::{
        GetConsoleProcessList, SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT,
    };

    unsafe extern "system" fn ignore_ctrl_c(ctrl_type: u32) -> i32 {
        if ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT {
            1
        } else {
            0
        }
    }

    /// Install a handler so Ctrl+C is delivered to the child process rather than
    /// terminating the pytool wrapper before the child cleans up (or before Win+R pause).
    pub fn install_parent_ctrl_c_handler() {
        unsafe {
            SetConsoleCtrlHandler(Some(ignore_ctrl_c), 1);
        }
    }

    pub fn owns_fresh_console() -> bool {
        unsafe {
            let mut buf = [0u32; 4];
            let count = GetConsoleProcessList(buf.as_mut_ptr(), buf.len() as u32);
            count == 1
        }
    }

    pub fn pause_if_fresh_console() {
        if !owns_fresh_console() {
            return;
        }
        print!("\nPress any key to continue...");
        let _ = io::stdout().flush();
        let ok = std::process::Command::new("cmd")
            .args(["/c", "pause"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let mut line = String::new();
            let _ = io::stdin().read_line(&mut line);
        }
        println!();
    }
}

#[cfg(not(windows))]
mod unix {
    pub fn install_parent_ctrl_c_handler() {}

    pub fn owns_fresh_console() -> bool {
        false
    }

    pub fn pause_if_fresh_console() {}
}

#[cfg(windows)]
pub use win::{install_parent_ctrl_c_handler, owns_fresh_console, pause_if_fresh_console};

#[cfg(not(windows))]
pub use unix::{install_parent_ctrl_c_handler, owns_fresh_console, pause_if_fresh_console};
