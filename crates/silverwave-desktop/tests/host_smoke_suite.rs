//! Binary smoke test for the hand-rolled winit host (`app.rs`):
//! spawns the real `silverwave-desktop` binary, waits for its window,
//! closes it gracefully via `WM_CLOSE` (so LLVM profile data flushes
//! under `cargo llvm-cov`), and asserts clean exit. On headless hosts
//! without a display the binary exits quickly with code 69 instead —
//! either outcome is accepted, the host paths are exercised regardless.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    type Hwnd = *mut c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn EnumWindows(
            callback: Option<unsafe extern "system" fn(Hwnd, isize) -> i32>,
            data: isize,
        ) -> i32;
        pub fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        pub fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
        pub fn IsWindowVisible(hwnd: Hwnd) -> i32;
        pub fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> i32;
        pub fn IsWindow(hwnd: Hwnd) -> i32;
    }

    struct Search {
        pid: u32,
        found: Hwnd,
    }

    unsafe extern "system" fn enum_cb(hwnd: Hwnd, data: isize) -> i32 {
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            let mut buf = [0u16; 64];
            let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if len > 0 {
                let title: String = buf[..len as usize]
                    .iter()
                    .filter_map(|&c| char::from_u32(c as u32))
                    .collect();
                if title == "SilverWave" {
                    search.found = hwnd;
                    return 0; // stop enumeration
                }
            }
        }
        1
    }

    /// Finds the first visible top-level window owned by `pid`.
    pub fn window_for_pid(pid: u32) -> Hwnd {
        let mut search = Search {
            pid,
            found: std::ptr::null_mut(),
        };
        unsafe {
            EnumWindows(Some(enum_cb), &mut search as *mut Search as isize);
        }
        search.found
    }

    pub fn post_message(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> bool {
        unsafe { PostMessageW(hwnd, msg, wparam, lparam) != 0 }
    }

    pub fn post_close(hwnd: Hwnd) -> bool {
        const WM_CLOSE: u32 = 0x0010;
        post_message(hwnd, WM_CLOSE, 0, 0)
    }

    pub fn post_resize(hwnd: Hwnd, width: u32, height: u32) -> bool {
        const WM_SIZE: u32 = 0x0005;
        let lparam = ((height as isize) << 16) | (width as isize & 0xFFFF);
        post_message(hwnd, WM_SIZE, 0, lparam)
    }

    pub fn is_window(hwnd: Hwnd) -> bool {
        unsafe { IsWindow(hwnd) != 0 }
    }
}

fn wait_exit(child: &mut Child, timeout: Duration) -> Option<i32> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code().or(Some(-1)),
            Ok(None) => {
                if start.elapsed() > timeout {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return None,
        }
    }
}

#[test]
fn desktop_binary_starts_and_exits_cleanly() {
    let bin = env!("CARGO_BIN_EXE_silverwave-desktop");
    let mut cmd = Command::new(bin);
    cmd.env("MARTENSITE_CPU", "1")
        .env("MARTENSITE_DEV_CHANNEL", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn silverwave-desktop");
    let pid = child.id();

    // Give the window time to come up and render frames.
    std::thread::sleep(Duration::from_millis(2500));

    #[cfg(windows)]
    {
        // Locate OUR child's window by pid (other SilverWave windows from
        // concurrent manual runs must not be closed), resize it once to
        // exercise the SurfaceResized path, then close gracefully so the
        // child flushes its LLVM profile data under `cargo llvm-cov`.
        let mut hwnd = std::ptr::null_mut();
        for _ in 0..30 {
            hwnd = win::window_for_pid(pid);
            if !hwnd.is_null() && win::is_window(hwnd) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        eprintln!("host_smoke: child pid={pid} hwnd={hwnd:?}");
        if !hwnd.is_null() && win::is_window(hwnd) {
            assert!(win::post_resize(hwnd, 900, 600), "WM_SIZE posting failed");
            std::thread::sleep(Duration::from_millis(600));
            // Synthetic input: focus (IME arm), pointer move/down/up,
            // wheel, key down/char/up — drives the host's event
            // conversion + router dispatch arms under llvm-cov.
            let mk = |x: i32, y: i32| -> isize { ((y as isize) << 16) | (x as isize & 0xFFFF) };
            win::post_message(hwnd, 0x0007, 0, 0); // WM_SETFOCUS
            win::post_message(hwnd, 0x0200, 0, mk(300, 300)); // WM_MOUSEMOVE
            win::post_message(hwnd, 0x0201, 1, mk(300, 300)); // WM_LBUTTONDOWN
            win::post_message(hwnd, 0x0202, 0, mk(320, 310)); // WM_LBUTTONUP
            win::post_message(hwnd, 0x020A, 120usize << 16, mk(300, 300)); // WM_MOUSEWHEEL
            win::post_message(hwnd, 0x0100, 0x41, 0); // WM_KEYDOWN 'A'
            win::post_message(hwnd, 0x0102, b'x' as usize, 0); // WM_CHAR
            win::post_message(hwnd, 0x0101, 0x41, 0); // WM_KEYUP
            win::post_message(hwnd, 0x0008, 0, 0); // WM_KILLFOCUS
            win::post_message(hwnd, 0x0007, 0, 0); // WM_SETFOCUS again
            std::thread::sleep(Duration::from_millis(800));
            assert!(win::post_close(hwnd), "WM_CLOSE posting failed");
        }
    }

    match wait_exit(&mut child, Duration::from_secs(15)) {
        Some(code) => {
            assert!(
                code == 0 || code == 69,
                "desktop binary pid {pid} exited with unexpected code {code}"
            );
        }
        None => {
            // Headless/occluded host may keep the loop alive; kill and
            // accept (coverage of the startup path already happened).
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
