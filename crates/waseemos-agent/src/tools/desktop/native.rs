//! FFI resources stay on one blocking thread; handles never cross an await boundary.
#[cfg(test)]
mod tests;
use serde_json::{json, Value};
use std::{path::Path, sync::Mutex};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
type Error = Box<dyn std::error::Error + Send + Sync>;
static DESKTOP: Mutex<()> = Mutex::new(());
fn fail(message: impl Into<String>) -> Error {
    std::io::Error::other(message.into()).into()
}
fn win_error(action: &str) -> Error {
    fail(format!("{action}: {}", std::io::Error::last_os_error()))
}
struct Dpi(DPI_AWARENESS_CONTEXT);
impl Drop for Dpi {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}
fn rect(window: HWND) -> Result<RECT, Error> {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(window, &mut r) } == 0 {
        return Err(win_error("GetWindowRect"));
    }
    Ok(r)
}
fn info(window: HWND) -> Value {
    let mut title = [0u16; 1024];
    let mut class = [0u16; 256];
    let mut pid = 0;
    // SAFETY: valid output buffers, API bounds match their capacities. Handles are checked by Windows.
    let (n, c) = unsafe {
        GetWindowThreadProcessId(window, &mut pid);
        (
            GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32),
            GetClassNameW(window, class.as_mut_ptr(), class.len() as i32),
        )
    };
    let bounds = rect(window)
        .ok()
        .map(|r| json!({"left":r.left,"top":r.top,"right":r.right,"bottom":r.bottom}));
    json!({"window":window as usize,"pid":pid,"title":String::from_utf16_lossy(&title[..n.max(0) as usize]),"class":String::from_utf16_lossy(&class[..c.max(0) as usize]),"bounds":bounds,"foreground":unsafe{GetForegroundWindow()}==window})
}
unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> windows_sys::core::BOOL {
    // SAFETY: EnumWindows/EnumChildWindows synchronously use the Vec pointer supplied by execute.
    let values = unsafe { &mut *(data as *mut Vec<Value>) };
    if values.len() >= 256 {
        return 0;
    }
    if unsafe { IsWindowVisible(window) } != 0 {
        values.push(info(window));
    }
    1
}
fn keyboard(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn mouse(flags: u32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: data,
                ..Default::default()
            },
        },
    }
}
fn send(inputs: &[INPUT]) -> Result<(), Error> {
    // SAFETY: INPUT is initialized, length fits u32, cbSize is the exact binding size.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        // Best effort release of our own keys/buttons after partial injection.
        let releases: Vec<_> = inputs
            .iter()
            .copied()
            .filter(|i| unsafe {
                match i.r#type {
                    INPUT_KEYBOARD => i.Anonymous.ki.dwFlags & KEYEVENTF_KEYUP != 0,
                    INPUT_MOUSE => {
                        i.Anonymous.mi.dwFlags & (MOUSEEVENTF_LEFTUP | MOUSEEVENTF_RIGHTUP) != 0
                    }
                    _ => false,
                }
            })
            .collect();
        if !releases.is_empty() {
            unsafe {
                SendInput(
                    releases.len() as u32,
                    releases.as_ptr(),
                    std::mem::size_of::<INPUT>() as i32,
                );
            }
        }
        return Err(fail(format!("Windows accepted {sent}/{} input events; foreground, UIPI or desktop restrictions may apply",inputs.len())));
    }
    Ok(())
}
fn key_code(name: &str) -> Result<u16, Error> {
    Ok(match name {
        "CTRL" | "CONTROL" => VK_CONTROL,
        "ALT" => VK_MENU,
        "SHIFT" => VK_SHIFT,
        "WIN" => VK_LWIN,
        "ENTER" => VK_RETURN,
        "TAB" => VK_TAB,
        "ESC" | "ESCAPE" => VK_ESCAPE,
        "SPACE" => VK_SPACE,
        "BACKSPACE" => VK_BACK,
        "DELETE" => VK_DELETE,
        "UP" => VK_UP,
        "DOWN" => VK_DOWN,
        "LEFT" => VK_LEFT,
        "RIGHT" => VK_RIGHT,
        "HOME" => VK_HOME,
        "END" => VK_END,
        "PAGEUP" => VK_PRIOR,
        "PAGEDOWN" => VK_NEXT,
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.as_bytes()[0] as u16,
        s if s.starts_with('F') => {
            let n: u16 = s[1..].parse()?;
            if !(1..=12).contains(&n) {
                return Err(fail("Function key must be F1..F12"));
            }
            VK_F1 + n - 1
        }
        _ => return Err(fail(format!("Unsupported key: {name}"))),
    })
}
struct Capture {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}
impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_null() && !self.memory.is_null() {
                SelectObject(self.memory, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.memory.is_null() {
                DeleteDC(self.memory);
            }
            if !self.screen.is_null() {
                ReleaseDC(std::ptr::null_mut(), self.screen);
            }
        }
    }
}
fn screenshot(window: HWND, path: &Path) -> Result<Value, Error> {
    if unsafe { IsIconic(window) } != 0 {
        return Err(fail("Restore the window before capturing"));
    }
    let mut r = rect(window)?;
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    r.left = r.left.max(left);
    r.top = r.top.max(top);
    r.right = r
        .right
        .min(left + unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) });
    r.bottom = r
        .bottom
        .min(top + unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) });
    let width = r.right - r.left;
    let height = r.bottom - r.top;
    if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 32_000_000 {
        return Err(fail(
            "Visible window capture must contain 1..32000000 pixels",
        ));
    }
    let mut capture = Capture {
        screen: unsafe { GetDC(std::ptr::null_mut()) },
        memory: std::ptr::null_mut(),
        bitmap: std::ptr::null_mut(),
        previous: std::ptr::null_mut(),
    };
    if capture.screen.is_null() {
        return Err(win_error("GetDC"));
    }
    capture.memory = unsafe { CreateCompatibleDC(capture.screen) };
    capture.bitmap = unsafe { CreateCompatibleBitmap(capture.screen, width, height) };
    if capture.memory.is_null() || capture.bitmap.is_null() {
        return Err(win_error("Create capture bitmap"));
    }
    capture.previous = unsafe { SelectObject(capture.memory, capture.bitmap) };
    if capture.previous.is_null() || capture.previous as isize == -1 {
        capture.previous = std::ptr::null_mut();
        return Err(win_error("SelectObject"));
    }
    if unsafe {
        BitBlt(
            capture.memory,
            0,
            0,
            width,
            height,
            capture.screen,
            r.left,
            r.top,
            SRCCOPY | CAPTUREBLT,
        )
    } == 0
    {
        return Err(win_error("BitBlt"));
    }
    unsafe {
        SelectObject(capture.memory, capture.previous);
    }
    capture.previous = std::ptr::null_mut();
    let mut bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    if unsafe {
        GetDIBits(
            capture.screen,
            capture.bitmap,
            0,
            height as u32,
            pixels.as_mut_ptr().cast(),
            &mut bitmap,
            DIB_RGB_COLORS,
        )
    } != height
    {
        return Err(win_error("GetDIBits"));
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    std::fs::create_dir_all(path)?;
    let file = path.join(format!("desktop-{}.png", uuid::Uuid::new_v4()));
    image::save_buffer(
        &file,
        &pixels,
        width as u32,
        height as u32,
        image::ColorType::Rgba8,
    )?;
    Ok(
        json!({"path":file,"width":width,"height":height,"left":r.left,"top":r.top,"media_type":"image/png","visible_pixels":true}),
    )
}
pub(super) fn execute(input: &Value, artifacts: &Path) -> Result<Value, Error> {
    let _lock = DESKTOP
        .lock()
        .map_err(|_| fail("Desktop operation lock failed"))?;
    let _dpi =
        Dpi(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) });
    let action = input["action"].as_str().unwrap_or("");
    if action == "windows" {
        let mut values = Vec::<Value>::new();
        unsafe {
            EnumWindows(Some(collect), &mut values as *mut _ as isize);
        }
        return Ok(json!({"windows":values,"limit":256,"truncated":values.len()>=256}));
    }
    let handle = input["window"]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v != 0)
        .ok_or_else(|| fail("window handle is required"))?;
    let window = handle as HWND;
    let mut pid = 0;
    if unsafe { IsWindow(window) } == 0
        || unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0
    {
        return Err(fail("Window no longer exists"));
    }
    if input["pid"].as_u64() != Some(pid as u64) {
        return Err(fail("pid does not match this window; inspect it again"));
    }
    match action {
        "inspect" => {
            let mut children = Vec::<Value>::new();
            unsafe {
                EnumChildWindows(window, Some(collect), &mut children as *mut _ as isize);
            }
            Ok(
                json!({"window":info(window),"classic_controls":children,"truncated":children.len()>=256}),
            )
        }
        "focus" => {
            unsafe {
                if IsIconic(window) != 0 {
                    ShowWindow(window, SW_RESTORE);
                }
                SetForegroundWindow(window);
            }
            if unsafe { GetForegroundWindow() } != window {
                return Err(fail(
                    "Windows refused foreground activation; select the window manually then retry",
                ));
            }
            Ok(info(window))
        }
        "screenshot" => screenshot(window, artifacts),
        "click" | "type" | "key" | "scroll" => {
            if action != "click" && unsafe { GetForegroundWindow() } != window {
                return Err(fail(
                    "Target window is not in the foreground; focus or inspect it first",
                ));
            }
            for key in [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN] {
                if unsafe { GetAsyncKeyState(key as i32) } < 0 {
                    return Err(fail(
                        "A modifier key is held; release it before desktop input",
                    ));
                }
            }
            let inputs = match action {
                "type" => {
                    let text = input["text"]
                        .as_str()
                        .ok_or_else(|| fail("text is required"))?;
                    if text.len() > 4096 {
                        return Err(fail("Text exceeds 4096 UTF-8 bytes"));
                    }
                    text.encode_utf16()
                        .flat_map(|unit| {
                            [
                                keyboard(0, unit, KEYEVENTF_UNICODE),
                                keyboard(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
                            ]
                        })
                        .collect::<Vec<_>>()
                }
                "key" => {
                    let key = input["key"]
                        .as_str()
                        .ok_or_else(|| fail("key is required"))?
                        .to_ascii_uppercase();
                    let names: Vec<_> = key.split('+').collect();
                    if names.is_empty() || names.len() > 4 {
                        return Err(fail("Use up to four keys, e.g. CTRL+SHIFT+S"));
                    }
                    let keys = names
                        .into_iter()
                        .map(key_code)
                        .collect::<Result<Vec<_>, _>>()?;
                    let flags = |key| {
                        if matches!(
                            key,
                            VK_LEFT
                                | VK_RIGHT
                                | VK_UP
                                | VK_DOWN
                                | VK_HOME
                                | VK_END
                                | VK_DELETE
                                | VK_PRIOR
                                | VK_NEXT
                                | VK_LWIN
                        ) {
                            KEYEVENTF_EXTENDEDKEY
                        } else {
                            0
                        }
                    };
                    keys.iter()
                        .map(|k| keyboard(*k, 0, flags(*k)))
                        .chain(
                            keys.iter()
                                .rev()
                                .map(|k| keyboard(*k, 0, flags(*k) | KEYEVENTF_KEYUP)),
                        )
                        .collect()
                }
                "click" | "scroll" => {
                    let x = input["x"]
                        .as_i64()
                        .and_then(|v| i32::try_from(v).ok())
                        .ok_or_else(|| fail("x pixel coordinate is required"))?;
                    let y = input["y"]
                        .as_i64()
                        .and_then(|v| i32::try_from(v).ok())
                        .ok_or_else(|| fail("y pixel coordinate is required"))?;
                    let r = rect(window)?;
                    if x < r.left || x >= r.right || y < r.top || y >= r.bottom {
                        return Err(fail("Input point is outside the target window"));
                    }
                    let hit = unsafe { WindowFromPoint(POINT { x, y }) };
                    if hit != window && unsafe { IsChild(window, hit) } == 0 {
                        return Err(fail("Another window overlaps that input point"));
                    }
                    if unsafe { SetCursorPos(x, y) } == 0 {
                        return Err(win_error("SetCursorPos"));
                    }
                    if action == "scroll" {
                        let n = input["notches"]
                            .as_i64()
                            .filter(|n| (-20..=20).contains(n) && *n != 0)
                            .ok_or_else(|| fail("notches must be -20..-1 or 1..20"))?;
                        vec![mouse(MOUSEEVENTF_WHEEL, (n as i32 * 120) as u32)]
                    } else {
                        match input["button"].as_str().unwrap_or("left") {
                            "left" => {
                                vec![mouse(MOUSEEVENTF_LEFTDOWN, 0), mouse(MOUSEEVENTF_LEFTUP, 0)]
                            }
                            "right" => vec![
                                mouse(MOUSEEVENTF_RIGHTDOWN, 0),
                                mouse(MOUSEEVENTF_RIGHTUP, 0),
                            ],
                            _ => return Err(fail("button must be left or right")),
                        }
                    }
                }
                _ => unreachable!(),
            };
            // Recheck immediately before injecting; OS focus may change between calls.
            if action != "click" && unsafe { GetForegroundWindow() } != window {
                return Err(fail("Foreground changed before input"));
            }
            send(&inputs)?;
            Ok(json!({"window":handle,"pid":pid,"action":action,"events_inserted":inputs.len()}))
        }
        _ => Err(fail("Unknown desktop action")),
    }
}
