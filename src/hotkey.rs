use crate::config::HotkeySpec;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Debug, Clone, Copy)]
pub enum HotkeyEvent {
    ToggleSearch,
    ToggleClipboard,
}

struct HookState {
    search: HotkeySpec,
    clipboard: HotkeySpec,
    paused: bool,
    tx: mpsc::Sender<HotkeyEvent>,
}

static HOOK_STATE: OnceLock<Arc<Mutex<HookState>>> = OnceLock::new();
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static CTRL_DOWN: AtomicBool = AtomicBool::new(false);
static ALT_DOWN: AtomicBool = AtomicBool::new(false);
static SHIFT_DOWN: AtomicBool = AtomicBool::new(false);

pub struct HotkeyController {
    state: Arc<Mutex<HookState>>,
}

impl HotkeyController {
    pub fn start(
        search: HotkeySpec,
        clipboard: HotkeySpec,
        on_trigger: impl Fn(HotkeyEvent) + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<HotkeyEvent>();
        let state = Arc::new(Mutex::new(HookState {
            search,
            clipboard,
            paused: false,
            tx,
        }));

        let _ = HOOK_STATE.set(state.clone());

        // Dispatch thread so the LL hook callback itself never blocks
        std::thread::spawn(move || {
            while let Ok(ev) = rx.recv() {
                on_trigger(ev);
            }
        });

        // Win32 message loop thread for WH_KEYBOARD_LL
        std::thread::spawn(move || unsafe {
            let hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0)
                .unwrap_or_default();

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if !hook.is_invalid() {
                let _ = UnhookWindowsHookEx(hook);
            }
        });

        Self { state }
    }

    pub fn update_hotkeys(&self, search: HotkeySpec, clipboard: HotkeySpec) {
        if let Ok(mut guard) = self.state.lock() {
            guard.search = search;
            guard.clipboard = clipboard;
        }
    }

    pub fn set_paused(&self, paused: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.paused = paused;
        }
    }
}

fn update_modifier_state(vk: u32, is_down: bool) {
    if vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32 {
        WIN_DOWN.store(is_down, Ordering::SeqCst);
    } else if vk == VK_CONTROL.0 as u32 || vk == VK_LCONTROL.0 as u32 || vk == VK_RCONTROL.0 as u32
    {
        CTRL_DOWN.store(is_down, Ordering::SeqCst);
    } else if vk == VK_MENU.0 as u32 || vk == VK_LMENU.0 as u32 || vk == VK_RMENU.0 as u32 {
        ALT_DOWN.store(is_down, Ordering::SeqCst);
    } else if vk == VK_SHIFT.0 as u32 || vk == VK_LSHIFT.0 as u32 || vk == VK_RSHIFT.0 as u32 {
        SHIFT_DOWN.store(is_down, Ordering::SeqCst);
    }
}

fn is_async_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn matches_modifiers(spec: &HotkeySpec) -> bool {
    // Cross-check with GetAsyncKeyState so a missed key-up (e.g. UAC/focus change) never leaves Win stuck
    let win_live = is_async_down(VK_LWIN.0) || is_async_down(VK_RWIN.0);
    let ctrl_live = is_async_down(VK_CONTROL.0) || is_async_down(VK_LCONTROL.0) || is_async_down(VK_RCONTROL.0);
    let alt_live = is_async_down(VK_MENU.0) || is_async_down(VK_LMENU.0) || is_async_down(VK_RMENU.0);
    let shift_live = is_async_down(VK_SHIFT.0) || is_async_down(VK_LSHIFT.0) || is_async_down(VK_RSHIFT.0);

    if !win_live {
        WIN_DOWN.store(false, Ordering::SeqCst);
    }
    if !ctrl_live {
        CTRL_DOWN.store(false, Ordering::SeqCst);
    }
    if !alt_live {
        ALT_DOWN.store(false, Ordering::SeqCst);
    }
    if !shift_live {
        SHIFT_DOWN.store(false, Ordering::SeqCst);
    }

    let win = win_live && WIN_DOWN.load(Ordering::SeqCst);
    let ctrl = ctrl_live && CTRL_DOWN.load(Ordering::SeqCst);
    let alt = alt_live && ALT_DOWN.load(Ordering::SeqCst);
    let shift = shift_live && SHIFT_DOWN.load(Ordering::SeqCst);

    spec.win == win && spec.ctrl == ctrl && spec.alt == alt && spec.shift == shift
}

/// Inject a harmless unassigned key-up (0xE8) so Windows cancels the Start Menu
/// without us ever swallowing the Win key-up event (which would stick Win down).
unsafe fn suppress_start_menu() {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0xE8),
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
}

unsafe extern "system" fn ll_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);

        // Ignore our own injected dummy key
        if (kb.flags.0 & LLKHF_INJECTED.0) != 0 {
            return CallNextHookEx(None, code, wparam, lparam);
        }

        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

        if is_down || is_up {
            update_modifier_state(kb.vkCode, is_down);
        }

        if is_down {
            if let Some(state_arc) = HOOK_STATE.get() {
                if let Ok(state) = state_arc.try_lock() {
                    if !state.paused {
                        if kb.vkCode == state.search.vk && matches_modifiers(&state.search) {
                            if state.search.win {
                                suppress_start_menu();
                            }
                            let _ = state.tx.send(HotkeyEvent::ToggleSearch);
                            return LRESULT(1);
                        }
                        if kb.vkCode == state.clipboard.vk && matches_modifiers(&state.clipboard) {
                            if state.clipboard.win {
                                suppress_start_menu();
                            }
                            let _ = state.tx.send(HotkeyEvent::ToggleClipboard);
                            return LRESULT(1);
                        }
                    }
                }
            }
        }
    }

    CallNextHookEx(None, code, wparam, lparam)
}
