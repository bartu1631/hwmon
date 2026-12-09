// Tiny always-on-top CPU / GPU / RAM overlay (usage + temperatures) in the top-left corner.
// Click-through, no taskbar button. Ctrl+Alt+Home hides/shows it, Ctrl+Alt+End quits.
#![windows_subsystem = "windows"]
use std::{arch::x86_64::__cpuid, cell::RefCell, mem::{size_of, transmute, zeroed}, ptr::{null, null_mut}};
use windows_sys::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::*, Performance::*, SystemInformation::*, Threading::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

// Same number PowerShell's Get-Counter gives; Task Manager shows the busiest engine, so it can differ a bit.
const GPU_COUNTER: &str = r"\GPU Engine(*engtype_3D)\Utilization Percentage";
// Signed PawnIO modules from PawnIO.Modules release 0.2.12 (LGPL-2.1).
static AMD_MODULE: &[u8] = include_bytes!("../assets/AMDFamily17.bin"); // AMD family 17h-1Ah (Zen..Zen 5)
static INTEL_MODULE: &[u8] = include_bytes!("../assets/IntelMSR.bin"); // any x64 Intel
const THM_TCON_CUR_TMP: u64 = 0x0005_9800; // SMN address of the Zen Tctl temperature register
const IA32_THERM_STATUS: u64 = 0x19C; // Intel core digital thermal sensor
const MSR_TEMPERATURE_TARGET: u64 = 0x1A2; // Intel TjMax
const IA32_PACKAGE_THERM_STATUS: u64 = 0x1B1; // Intel package digital thermal sensor
const HK_TOGGLE: i32 = 1; // Ctrl+Alt+Home: hide / show
const HK_EXIT: i32 = 2; // Ctrl+Alt+End: quit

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

/// Decode THM_TCON_CUR_TMP: bits 31..21 are Tctl in 1/8 °C; bit 19 means the -49 °C range.
fn tctl(raw: u32) -> f64 {
    let t = ((raw >> 21) & 0x7FF) as f64 / 8.0;
    if raw & (1 << 19) != 0 { t - 49.0 } else { t }
}

/// Intel thermal status MSRs hold "degrees below TjMax" in bits 22..16.
fn intel_temp(tj_max: f64, raw: u32) -> f64 { tj_max - ((raw >> 16) & 0x7F) as f64 }

unsafe fn cpu_ticks() -> (u64, u64) {
    let (mut idle, mut kernel, mut user) = unsafe { (zeroed(), zeroed(), zeroed()) };
    unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    (ft(idle), ft(kernel) + ft(user)) // kernel time already includes idle
}

type PawnExec = unsafe extern "system" fn(HANDLE, *const u8, *const u64, usize, *mut u64, usize, *mut usize) -> i32;

enum Cpu {
    Amd { pci_lock: HANDLE },
    Intel { tj_max: f64, msr: u64 },
}

/// CPU temperature through the PawnIO driver (installed separately, needs admin): AMD Zen or Intel.
struct CpuTemp { pawn: HANDLE, exec: PawnExec, cpu: Cpu }

impl CpuTemp {
    unsafe fn open() -> Option<Self> {
        unsafe {
            let dir = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
            // Full path + restricted search: we run elevated, so never pick up a DLL from the exe's folder.
            let lib = LoadLibraryExW(wide(&format!(r"{dir}\PawnIO\PawnIOLib.dll")).as_ptr(), null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
            if lib.is_null() { return None; }
            let open: unsafe extern "system" fn(*mut HANDLE) -> i32 = transmute(GetProcAddress(lib, c"pawnio_open".as_ptr().cast())?);
            let load: unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32 = transmute(GetProcAddress(lib, c"pawnio_load".as_ptr().cast())?);
            let exec: PawnExec = transmute(GetProcAddress(lib, c"pawnio_execute".as_ptr().cast())?);
            let id = __cpuid(0);
            let intel = [id.ebx, id.edx, id.ecx].map(u32::to_le_bytes).concat() == b"GenuineIntel";
            let module = if intel { INTEL_MODULE } else { AMD_MODULE };
            let mut pawn = null_mut();
            // Each module refuses other vendors (and AMD pre-Zen) at load time; then we just skip CPU temp.
            if open(&mut pawn) < 0 || load(pawn, module.as_ptr(), module.len()) < 0 { return None; }
            let mut me = Self { pawn, exec, cpu: Cpu::Amd { pci_lock: null_mut() } };
            me.cpu = if intel {
                // TjMax in bits 23..16; some old CPUs leave it 0, 100 °C is Intel's usual value then.
                let tj = me.call(c"ioctl_read_msr", MSR_TEMPERATURE_TARGET)
                    .map(|v| ((v >> 16) & 0xFF) as f64).filter(|&t| t > 0.0).unwrap_or(100.0);
                // Package sensor (CPUID.06H:EAX[6], Sandy Bridge+); else the core sensor of whatever core we land on.
                let package = __cpuid(6).eax & (1 << 6) != 0;
                Cpu::Intel { tj_max: tj, msr: if package { IA32_PACKAGE_THERM_STATUS } else { IA32_THERM_STATUS } }
            } else {
                // Other monitoring tools (HWiNFO, FanControl...) share the SMN index/data ports through this mutex.
                Cpu::Amd { pci_lock: CreateMutexW(null(), 0, wide(r"Global\Access_PCI").as_ptr()) }
            };
            Some(me)
        }
    }

    /// One-in, one-out PawnIO call.
    unsafe fn call(&self, name: &std::ffi::CStr, arg: u64) -> Option<u64> {
        let (mut out, mut n) = ([0u64], 0usize);
        let hr = unsafe { (self.exec)(self.pawn, name.as_ptr().cast(), [arg].as_ptr(), 1, out.as_mut_ptr(), 1, &mut n) };
        (hr >= 0).then_some(out[0])
    }

    unsafe fn read(&self) -> Option<f64> {
        unsafe {
            match self.cpu {
                Cpu::Amd { pci_lock } => {
                    let w = WaitForSingleObject(pci_lock, 100);
                    if !pci_lock.is_null() && w != WAIT_OBJECT_0 && w != WAIT_ABANDONED { return None; }
                    let v = self.call(c"ioctl_read_smn", THM_TCON_CUR_TMP);
                    ReleaseMutex(pci_lock);
                    v.map(|v| tctl(v as u32))
                }
                Cpu::Intel { tj_max, msr } => self.call(c"ioctl_read_msr", msr)
                    .filter(|&v| msr != IA32_THERM_STATUS || v & (1 << 31) != 0) // core sensor has a "valid" bit
                    .map(|v| intel_temp(tj_max, v as u32)),
            }
        }
    }
}

struct Sensors {
    prev: (u64, u64),
    gpu_load: Option<(PDH_HQUERY, PDH_HCOUNTER)>,
    adapters: Vec<(u32, bool)>, // (handle, driver reports fan speed)
    cpu_temp: Option<CpuTemp>,
}

/// One D3DKMT adapter query into `out`; false if the driver doesn't answer it.
unsafe fn adapter_info<T>(adapter: u32, ty: KMTQUERYADAPTERINFOTYPE, out: &mut T) -> bool {
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter,
        Type: ty,
        pPrivateDriverData: (out as *mut T).cast(),
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    unsafe { D3DKMTQueryAdapterInfo(&mut q) == 0 }
}

impl Sensors {
    unsafe fn new() -> Self {
        unsafe {
            let (mut q, mut c) = (zeroed(), zeroed());
            let gpu_load = (PdhOpenQueryW(null(), 0, &mut q) == 0
                && PdhAddEnglishCounterW(q, wide(GPU_COUNTER).as_ptr(), 0, &mut c) == 0)
                .then(|| { PdhCollectQueryData(q); (q, c) });
            // Adapter handles stay open for the life of the process.
            let mut e = D3DKMT_ENUMADAPTERS2::default();
            D3DKMTEnumAdapters2(&mut e);
            let mut list = vec![zeroed::<D3DKMT_ADAPTERINFO>(); e.NumAdapters as usize];
            e.pAdapters = list.as_mut_ptr();
            let adapters = if D3DKMTEnumAdapters2(&mut e) == 0 {
                list[..e.NumAdapters as usize].iter().map(|a| {
                    let mut caps = D3DKMT_ADAPTER_PERFDATACAPS::default();
                    (a.hAdapter, adapter_info(a.hAdapter, KMTQAITYPE_ADAPTERPERFDATA_CAPS, &mut caps) && caps.MaxFanRPM > 0)
                }).collect()
            } else { Vec::new() };
            Self { prev: cpu_ticks(), gpu_load, adapters, cpu_temp: CpuTemp::open() }
        }
    }

    unsafe fn gpu_pct(&self) -> Option<f64> {
        let (query, counter) = self.gpu_load?;
        unsafe {
            PdhCollectQueryData(query);
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, null_mut());
            let mut buf = vec![0u64; size as usize / 8 + 1]; // u64 for alignment
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, buf.as_mut_ptr().cast()) != 0 {
                return Some(0.0);
            }
            Some(std::slice::from_raw_parts(buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize)
                .iter()
                .filter(|it| it.FmtValue.CStatus <= PDH_CSTATUS_NEW_DATA)
                .map(|it| it.FmtValue.Anonymous.doubleValue)
                .sum::<f64>()
                .min(100.0))
        }
    }

    /// Temperature and fan RPM of the hottest GPU, as Task Manager reads them (WDDM 2.4+ driver;
    /// virtual adapters report 0 °C). Fan is None when the driver doesn't report it; 0 RPM = fans stopped.
    unsafe fn gpu_sensors(&self) -> Option<(f64, Option<u32>)> {
        self.adapters.iter().filter_map(|&(h, has_fan)| unsafe {
            let mut p: D3DKMT_ADAPTER_PERFDATA = zeroed();
            (adapter_info(h, KMTQAITYPE_ADAPTERPERFDATA, &mut p) && p.Temperature > 0)
                .then(|| (p.Temperature as f64 / 10.0, (has_fan || p.FanRPM > 0).then_some(p.FanRPM))) // deci-°C
        }).max_by(|a, b| a.0.total_cmp(&b.0))
    }

    unsafe fn text(&mut self) -> String {
        unsafe {
            let now = cpu_ticks();
            let cpu = cpu_pct(self.prev, now);
            self.prev = now;
            let temp = |t: Option<f64>| t.map(|t| format!(" {t:.0}°C")).unwrap_or_default();
            let mut s = format!("CPU {cpu:.0}%{}", temp(self.cpu_temp.as_ref().and_then(|c| c.read())));
            if let Some(g) = self.gpu_pct() {
                let (t, fan) = self.gpu_sensors().unzip();
                let fan = fan.flatten().map(|rpm| format!(" {rpm} RPM")).unwrap_or_default();
                s += &format!("   GPU {g:.0}%{}{fan}", temp(t));
            }
            let mut m: MEMORYSTATUSEX = zeroed();
            m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            GlobalMemoryStatusEx(&mut m);
            let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
            s + &format!("   RAM {:.1}/{:.0} GB", gb(m.ullTotalPhys - m.ullAvailPhys), gb(m.ullTotalPhys))
        }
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

unsafe fn update(hwnd: HWND, text: String) {
    unsafe {
        let (r, pad) = UI.with_borrow_mut(|ui| {
            ui.text = text.encode_utf16().collect();
            let dc = GetDC(hwnd);
            let r = draw(dc, ui, DT_CALCRECT);
            ReleaseDC(hwnd, dc);
            (r, ui.pad)
        });
        // Re-assert topmost every tick: a fullscreen game that makes itself topmost would otherwise cover us.
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, r.right + pad, r.bottom + pad, SWP_NOMOVE | SWP_NOACTIVATE);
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
        // Non-character keys only: Ctrl+Alt+<letter> is AltGr+<letter> (Turkish Q: AltGr+Q = @).
        // The hotkeys double as a single-instance guard.
        let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        if RegisterHotKey(hwnd, HK_TOGGLE, mods, VK_HOME as u32) == 0 || RegisterHotKey(hwnd, HK_EXIT, mods, VK_END as u32) == 0 {
            MessageBoxW(null_mut(), wide("Ctrl+Alt+Home / Ctrl+Alt+End alınamadı: hwmon zaten açık olabilir.").as_ptr(), class.as_ptr(), MB_ICONWARNING);
            return;
        }

        let mut sensors = Sensors::new();
        update(hwnd, sensors.text());
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, 1, 1000, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let visible = IsWindowVisible(hwnd) != 0;
            match (msg.message, msg.wParam as i32) {
                (WM_TIMER, _) if visible => update(hwnd, sensors.text()), // no polling while hidden
                (WM_HOTKEY, HK_EXIT) => break,
                (WM_HOTKEY, HK_TOGGLE) if visible => { ShowWindow(hwnd, SW_HIDE); }
                (WM_HOTKEY, HK_TOGGLE) => { update(hwnd, sensors.text()); ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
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

#[test]
fn tctl_decode() {
    assert_eq!(tctl(360 << 21), 45.0); // 45 °C = 360 eighths
    assert_eq!(tctl(((94 * 8) << 21) | (1 << 19)), 45.0); // range-select bit: 94 - 49
    assert_eq!(tctl((365 << 21) | 0x1F_FFFF & !(1 << 19)), 45.625); // low bits ignored
}

#[test]
fn intel_temp_decode() {
    assert_eq!(intel_temp(100.0, 45 << 16), 55.0); // 45 below TjMax
    assert_eq!(intel_temp(95.0, (1 << 31) | (30 << 16) | 0xFFFF), 65.0); // valid bit + status bits ignored
    assert_eq!(intel_temp(100.0, 0x7F << 23), 100.0); // bits above 22 are not part of the readout
}
