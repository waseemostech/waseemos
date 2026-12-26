use super::*;
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
struct Fixture {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    previous: usize,
    cursor: POINT,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        unsafe {
            SetCursorPos(self.cursor.x, self.cursor.y);
            SetForegroundWindow(self.previous as HWND);
        }
    }
}
#[test]
#[ignore = "Uses an owned visible Windows test window and actual desktop input; requires an unlocked interactive desktop"]
fn actual_owned_window_click_unicode_keys_and_capture() {
    let previous = unsafe { GetForegroundWindow() } as usize;
    let mut cursor = POINT::default();
    unsafe {
        GetCursorPos(&mut cursor);
    }
    let (ready, rx) = std::sync::mpsc::channel();
    let (stop, stopped) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _dpi = Dpi(unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        });
        let class = wide("STATIC");
        let title = wide("WaseemOS owned desktop acceptance");
        let edit = wide("EDIT");
        let window = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                80,
                80,
                520,
                300,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!window.is_null(), "{}", std::io::Error::last_os_error());
        let child = unsafe {
            CreateWindowExW(
                WS_EX_CLIENTEDGE,
                edit.as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32,
                20,
                30,
                430,
                170,
                window,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!child.is_null());
        unsafe {
            // Keep only this disposable test window visible. Actual mouse input
            // activates it through the normal Windows input path.
            SetWindowPos(
                window,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            SetForegroundWindow(window);
            UpdateWindow(window);
        }
        ready.send((window as usize, child as usize)).unwrap();
        loop {
            if stopped.try_recv().is_ok() {
                break;
            }
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0
            {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        unsafe {
            DestroyWindow(window);
        }
    });
    let _fixture = Fixture {
        stop: Some(stop),
        thread: Some(thread),
        previous,
        cursor,
    };
    let (window, child) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let pid = std::process::id();
    let windows = execute(&json!({"action":"windows"}), dir.path()).unwrap();
    assert!(windows["windows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["window"] == window as u64));
    let inspected = execute(
        &json!({"action":"inspect","window":window,"pid":pid}),
        dir.path(),
    )
    .unwrap();
    assert!(inspected["classic_controls"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["class"] == "Edit"));
    let bounds = rect(child as HWND).unwrap();
    execute(
        &json!({"action":"click","window":window,"pid":pid,"x":bounds.left+20,"y":bounds.top+20}),
        dir.path(),
    )
    .unwrap();
    let activated = std::time::Instant::now();
    while unsafe { GetForegroundWindow() } != window as HWND {
        assert!(
            activated.elapsed() < std::time::Duration::from_secs(3),
            "Native click did not activate the owned window"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    execute(
        &json!({"action":"focus","window":window,"pid":pid}),
        dir.path(),
    )
    .unwrap();
    execute(
        &json!({"action":"type","window":window,"pid":pid,"text":"WaseemOS verified اردو"}),
        dir.path(),
    )
    .unwrap();
    let wait = |expected: &str| {
        let start = std::time::Instant::now();
        loop {
            if info(child as HWND)["title"] == expected {
                break;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(3),
                "actual edit state: {}",
                info(child as HWND)
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait("WaseemOS verified اردو");
    execute(
        &json!({"action":"key","window":window,"pid":pid,"key":"CTRL+HOME"}),
        dir.path(),
    )
    .unwrap();
    // A plain Win32 EDIT does not implement Ctrl+A. Select using its native
    // document-navigation shortcuts instead of faking selection with EM_SETSEL.
    execute(
        &json!({"action":"key","window":window,"pid":pid,"key":"CTRL+SHIFT+END"}),
        dir.path(),
    )
    .unwrap();
    execute(
        &json!({"action":"type","window":window,"pid":pid,"text":"actual-desktop-edit"}),
        dir.path(),
    )
    .unwrap();
    wait("actual-desktop-edit");
    let capture = execute(
        &json!({"action":"screenshot","window":window,"pid":pid}),
        dir.path(),
    )
    .unwrap();
    let image = image::open(capture["path"].as_str().unwrap()).unwrap();
    assert_eq!(image.width(), capture["width"].as_u64().unwrap() as u32);
    assert!(image.width() > 400 && image.height() > 200);
    assert!(execute(
        &json!({"action":"type","window":window,"pid":0,"text":"must not type"}),
        dir.path()
    )
    .is_err());
    println!("Verified real Win32 enumeration, control bounds, foreground, mouse click, Unicode keyboard input, native key-chord selection/replacement and PNG capture of an owned test window");
}
