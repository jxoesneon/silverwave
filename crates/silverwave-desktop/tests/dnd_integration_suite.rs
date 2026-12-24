//! OS-level drop delivery test (Windows): a real window with
//! `DragAcceptFiles` enabled receives a `WM_DROPFILES` payload and its
//! window procedure extracts the dropped path via `DragQueryFileW`.
//!
//! Note: the desktop app itself consumes drops through winit-win32's
//! OLE `IDropTarget` (registered automatically because
//! `WindowAttributesWindows::drag_and_drop` defaults to `true`),
//! which surfaces Explorer drags as `DragEntered`/`DragDropped`/
//! `DataTransferReceived` events handled in `app.rs`. This test proves
//! the underlying OS delivery mechanism (HDROP construction + message
//! routing + path extraction) that both paths share; payload-to-editor
//! extraction is covered by unit tests on `dropped_text` in `app.rs`.

#[cfg(windows)]
mod test {
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;

    static RECEIVED: AtomicBool = AtomicBool::new(false);
    static GOT_PATH: Mutex<Option<String>> = Mutex::new(None);

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassExW(wc: *const WndClassEx) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: *mut c_void,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn DragAcceptFiles(hwnd: Hwnd, accept: i32) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(drop: *mut c_void, index: u32, file: *mut u16, size: u32) -> u32;
        fn DragFinish(drop: *mut c_void);
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
        #[allow(dead_code)]
        fn GlobalFree(mem: *mut c_void) -> *mut c_void;
    }

    #[repr(C)]
    struct WndClassEx {
        size: u32,
        style: u32,
        wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
        cls_extra: i32,
        wnd_extra: i32,
        instance: Hinstance,
        icon: *mut c_void,
        cursor: *mut c_void,
        background: *mut c_void,
        menu_name: *const u16,
        class_name: *const u16,
        icon_small: *mut c_void,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
        private: u32,
    }

    const WM_DROPFILES: u32 = 0x0233;

    unsafe extern "system" fn wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        if msg == WM_DROPFILES {
            let drop = wparam as *mut c_void;
            let count = unsafe { DragQueryFileW(drop, 0xFFFF_FFFF, null_mut(), 0) };
            if count >= 1 {
                let needed = unsafe { DragQueryFileW(drop, 0, null_mut(), 0) };
                let mut buf = vec![0u16; needed as usize + 1];
                let copied =
                    unsafe { DragQueryFileW(drop, 0, buf.as_mut_ptr(), needed + 1) } as usize;
                buf.truncate(copied);
                let path = std::ffi::OsString::from_wide(&buf)
                    .to_string_lossy()
                    .into_owned();
                if let Ok(mut slot) = GOT_PATH.lock() {
                    *slot = Some(path);
                }
            }
            unsafe { DragFinish(drop) };
            RECEIVED.store(true, Ordering::SeqCst);
            return 0;
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain([0]).collect()
    }

    /// Allocates an HDROP (global moveable memory) holding a DROPFILES
    /// header followed by a double-null-terminated wide path list.
    fn make_hdrop(path: &str) -> *mut c_void {
        unsafe {
            let wide_path = wide(path);
            let mut payload = wide_path.clone();
            payload.push(0); // second terminator
            let bytes = 20 + payload.len() * 2;
            let mem = GlobalAlloc(0x0002 | 0x0040, bytes); // GMEM_MOVEABLE | GMEM_ZEROINIT
            assert!(!mem.is_null(), "GlobalAlloc failed");
            let p = GlobalLock(mem) as *mut u8;
            assert!(!p.is_null(), "GlobalLock failed");
            std::ptr::write_unaligned(p.cast::<u32>(), 20); // pFiles offset
            std::ptr::write_unaligned(p.add(16).cast::<i32>(), 1); // fWide
            std::ptr::copy_nonoverlapping(
                payload.as_ptr() as *const u8,
                p.add(20),
                payload.len() * 2,
            );
            GlobalUnlock(mem);
            mem
        }
    }

    #[test]
    fn os_delivers_dropfiles_with_path_to_window() {
        RECEIVED.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = GOT_PATH.lock() {
            *slot = None;
        }
        let sketch = std::env::temp_dir().join("silverwave-dnd-sketch.swave");
        std::fs::write(&sketch, "bd sd hh cp").unwrap();
        let expected = sketch.to_string_lossy().into_owned();

        let (hwnd, instance) = unsafe {
            let instance = GetModuleHandleW(null());
            let cls = wide("SilverWaveDndTestWindow");
            let wc = WndClassEx {
                size: std::mem::size_of::<WndClassEx>() as u32,
                style: 0,
                wnd_proc: Some(wnd_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: null_mut(),
                cursor: null_mut(),
                background: null_mut(),
                menu_name: null(),
                class_name: cls.as_ptr(),
                icon_small: null_mut(),
            };
            assert_ne!(RegisterClassExW(&wc), 0, "RegisterClassExW failed");
            let title = wide("dnd-test");
            let hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                64,
                64,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            );
            assert!(!hwnd.is_null(), "CreateWindowExW failed");
            (hwnd, instance)
        };
        let _ = instance;

        unsafe {
            assert_ne!(DragAcceptFiles(hwnd, 1), 0, "DragAcceptFiles failed");
            let drop = make_hdrop(&expected);
            assert_ne!(
                PostMessageW(hwnd, WM_DROPFILES, drop as usize, 0),
                0,
                "PostMessageW(WM_DROPFILES) failed"
            );
            // Pump until handled (proc calls DragFinish itself) or timeout.
            let deadline = Instant::now() + Duration::from_secs(5);
            while !RECEIVED.load(Ordering::SeqCst) && Instant::now() < deadline {
                let mut msg = Msg::default();
                let got = GetMessageW(&mut msg, hwnd, 0, 0);
                if got > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            DestroyWindow(hwnd);
        }

        assert!(
            RECEIVED.load(Ordering::SeqCst),
            "window never received WM_DROPFILES"
        );
        let got = GOT_PATH.lock().unwrap().clone();
        assert_eq!(got.as_deref(), Some(expected.as_str()));
    }
}

#[cfg(not(windows))]
#[test]
fn dnd_integration_is_windows_only() {
    // No-op on non-Windows hosts: winit's OLE drop path is Windows-only
    // in the pinned version; payload extraction is unit-tested in app.rs.
}
