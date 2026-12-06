// Tiny always-on-top CPU / RAM / GPU overlay in the top-left corner.
// Click-through, no taskbar button. Exit with Ctrl+Alt+Q.
#![windows_subsystem = "windows"]
use std::{cell::RefCell, mem::{size_of, zeroed}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Performance::*, SystemInformation::*, Threading::GetSystemTimes},
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

// Same number PowerShell's Get-Counter gives; Task Manager shows the busiest engine, so it can differ a bit.
const GPU_COUNTER: &str = r"\GPU Engine(*engtype_3D)\Utilization Percentage";

struct Ui { text: Vec<u16>, font: HFONT, pad: i32 }
thread_local!(static UI: RefCell<Ui> = RefCell::new(Ui { text: Vec::new(), font: null_mut(), pad: 4 }));

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

fn ft(f: FILETIME) -> u64 { (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64 }

/// CPU busy % between two (idle, total) tick samples.
fn cpu_pct(prev: (u64, u64), cur: (u64, u64)) -> f64 {
    let total = cur.1.saturating_sub(prev.1);
    if total == 0 { return 0.0; }
    100.0 * (1.0 - cur.0.saturating_sub(prev.0) as f64 / total as f64)
}

unsafe fn cpu_ticks() -> (u64, u64) {
    let (mut idle, mut kernel, mut user) = unsafe { (zeroed(), zeroed(), zeroed()) };
    unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    (ft(idle), ft(kernel) + ft(user)) // kernel time already includes idle
}

unsafe fn gpu_pct(query: PDH_HQUERY, counter: PDH_HCOUNTER) -> f64 {
    unsafe {
        PdhCollectQueryData(query);
        let (mut size, mut count) = (0u32, 0u32);
        PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, null_mut());
        let mut buf = vec![0u64; size as usize / 8 + 1]; // u64 for alignment
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, buf.as_mut_ptr().cast()) != 0 {
            return 0.0;
        }
        std::slice::from_raw_parts(buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize)
            .iter()
            .filter(|it| it.FmtValue.CStatus <= PDH_CSTATUS_NEW_DATA)
            .map(|it| it.FmtValue.Anonymous.doubleValue)
            .sum::<f64>()
            .min(100.0)
    }
}

unsafe fn draw(dc: HDC, ui: &Ui, flags: u32) -> RECT {
    let mut r = RECT { left: ui.pad, top: ui.pad, right: 10_000, bottom: 10_000 };
    unsafe {
        SelectObject(dc, ui.font);
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, 0x00FF_FFFF);
        DrawTextW(dc, ui.text.as_ptr(), ui.text.len() as i32, &mut r, DT_SINGLELINE | DT_NOPREFIX | flags);
    }
    r
}

unsafe fn update(hwnd: HWND, prev: &mut (u64, u64), gpu: Option<(PDH_HQUERY, PDH_HCOUNTER)>) {
    unsafe {
        let now = cpu_ticks();
        let cpu = cpu_pct(*prev, now);
        *prev = now;
        let mut m: MEMORYSTATUSEX = zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        let mut t = format!(
            "CPU {cpu:.0}%   RAM {}%  {:.1}/{:.0} GB",
            m.dwMemoryLoad, gb(m.ullTotalPhys - m.ullAvailPhys), gb(m.ullTotalPhys)
        );
        if let Some((q, c)) = gpu { t += &format!("   GPU {:.0}%", gpu_pct(q, c)); }

        let (r, pad) = UI.with_borrow_mut(|ui| {
            ui.text = t.encode_utf16().collect();
            let dc = GetDC(hwnd);
            let r = draw(dc, ui, DT_CALCRECT);
            ReleaseDC(hwnd, dc);
            (r, ui.pad)
        });
        SetWindowPos(hwnd, null_mut(), 0, 0, r.right + pad, r.bottom + pad, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        InvalidateRect(hwnd, null(), 1);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg != WM_PAINT { return DefWindowProcW(hwnd, msg, wp, lp); }
        let mut ps = zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        UI.with_borrow(|ui| draw(dc, ui, 0));
        EndPaint(hwnd, &ps);
        0
    }
}

fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem() as i32;
        let mut lf: LOGFONTW = zeroed();
        lf.lfHeight = -10 * dpi / 72; // 10 pt
        lf.lfWeight = FW_SEMIBOLD as i32;
        lf.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()).for_each(|(d, s)| *d = s);
        UI.with_borrow_mut(|ui| { ui.font = CreateFontIndirectW(&lf); ui.pad = 4 * dpi / 96; });

        let hinst = GetModuleHandleW(null());
        let class = wide("hwmon");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
            ..zeroed()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 1, 1,
            null_mut(), null_mut(), hinst, null(),
        );
        SetLayeredWindowAttributes(hwnd, 0, 200, LWA_ALPHA);
        // The hotkey doubles as a single-instance guard.
        if RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'Q' as u32) == 0 {
            MessageBoxW(null_mut(), wide("Ctrl+Alt+Q alınamadı: hwmon zaten açık olabilir.").as_ptr(), class.as_ptr(), MB_ICONWARNING);
            return;
        }

        let (mut q, mut c) = (zeroed(), zeroed());
        let gpu = (PdhOpenQueryW(null(), 0, &mut q) == 0
            && PdhAddEnglishCounterW(q, wide(GPU_COUNTER).as_ptr(), 0, &mut c) == 0)
            .then(|| { PdhCollectQueryData(q); (q, c) });

        let mut prev = cpu_ticks();
        update(hwnd, &mut prev, gpu);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, 1000, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            match msg.message {
                WM_TIMER => update(hwnd, &mut prev, gpu),
                WM_HOTKEY => break,
                _ => { DispatchMessageW(&msg); }
            }
        }
    }
}

#[test]
fn cpu_pct_math() {
    assert_eq!(cpu_pct((0, 0), (25, 100)), 75.0);
    assert_eq!(cpu_pct((10, 10), (10, 10)), 0.0); // no time passed
    assert_eq!(cpu_pct((0, 0), (100, 100)), 0.0); // fully idle
}
