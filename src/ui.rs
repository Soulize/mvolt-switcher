use crate::{config::{self, Config, Rule}, monitor::{Monitor, WM_STATUS, WM_PROFILES}, profiles, startup,
    win::{equal, from_wide, wide, Handle}};
use std::{cell::RefCell, env, mem, ptr::{null, null_mut}, sync::{Arc, Mutex}, thread};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM, ERROR_ALREADY_EXISTS, POINT, RECT},
    Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, GetStockObject, UpdateWindow, DEFAULT_GUI_FONT, LOGPIXELSX, HBRUSH},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Controls::Dialogs::{GetOpenFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OFN_EXPLORER, OFN_NOCHANGEDIR},
        Shell::{Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE},
        WindowsAndMessaging::*,
    },
};

const CLASS: &str = "MVoltProfileSwitcherWindow";
const TITLE: &str = "mVolt+ Profile Switcher";
const WM_TRAY: u32 = WM_APP + 2;
const WM_SHOW_APP: u32 = WM_APP + 3;
const WM_STARTUP_STATUS: u32 = WM_APP + 4;
const ID_BROWSE_MVOLT: usize = 101;
const ID_LIST: usize = 102;
const ID_BROWSE_GAME: usize = 103;
const ID_ADD: usize = 104;
const ID_UPDATE: usize = 105;
const ID_DELETE: usize = 106;
const ID_UP: usize = 107;
const ID_DOWN: usize = 108;
const ID_SAVE: usize = 109;
const ID_REAPPLY: usize = 110;
const ID_HIDE: usize = 111;
const ID_EXIT: usize = 112;
const ID_PAUSE: usize = 113;
const ID_STARTUP_ENABLE: usize = 114;
const ID_STARTUP_DISABLE: usize = 115;
const ID_MVOLT: usize = 116;
const ID_GPU_ID: usize = 117;
const ID_DEFAULT_PROFILE: usize = 118;
const ID_PROFILE: usize = 119;
const ID_REFRESH_PROFILES: usize = 120;

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

struct Ui {
    hwnd: HWND,
    mvolt: HWND,
    gpu_id: HWND,
    default_profile: HWND,
    list: HWND,
    exe: HWND,
    profile: HWND,
    profile_status: HWND,
    profile_names: Vec<String>,
    profile_source: Option<profiles::Source>,
    profile_pending: Option<profiles::Request>,
    pause_button: HWND,
    startup_text: HWND,
    monitor_text: HWND,
    target_text: HWND,
    detail_text: HWND,
    rules: Vec<Rule>,
    saved: Option<Config>,
    monitor: Monitor,
    tray: bool,
    taskbar_created: u32,
    startup_busy: bool,
    startup_result: Arc<Mutex<Option<Result<String, String>>>>,
}

fn error(hwnd: HWND, text: &str) {
    unsafe { MessageBoxW(hwnd, wide(text).as_ptr(), wide(TITLE).as_ptr(), MB_OK | MB_ICONERROR); }
}

fn text(hwnd: HWND) -> String {
    unsafe {
        let length = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buffer = vec![0u16; length + 1];
        GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        from_wide(&buffer)
    }
}

fn set(hwnd: HWND, value: &str) {
    unsafe { SetWindowTextW(hwnd, wide(value).as_ptr()); }
}

fn dpi() -> i32 {
    unsafe {
        let dc = GetDC(null_mut());
        if dc.is_null() { return 96; }
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as _);
        ReleaseDC(null_mut(), dc);
        dpi.max(96)
    }
}

fn scale(value: i32, dpi: i32) -> i32 { (value * dpi + 48) / 96 }

struct Layout { hwnd: HWND, dpi: i32 }

impl Layout {
    fn control(&self, class: &str, caption: &str, style: u32, extended: u32, id: usize, bounds: (i32, i32, i32, i32)) -> HWND {
        let (x, y, w, h) = bounds;
        unsafe {
            let child = CreateWindowExW(extended, wide(class).as_ptr(), wide(caption).as_ptr(), WS_CHILD | WS_VISIBLE | style,
                scale(x, self.dpi), scale(y, self.dpi), scale(w, self.dpi), scale(h, self.dpi),
                self.hwnd, id as _, GetModuleHandleW(null()), null());
            if !child.is_null() {
                SendMessageW(child, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 1);
            }
            child
        }
    }
    fn label(&self, caption: &str, bounds: (i32, i32, i32, i32)) -> HWND {
        self.control("STATIC", caption, 0, 0, 0, bounds)
    }
    fn edit(&self, caption: &str, bounds: (i32, i32, i32, i32)) -> HWND {
        self.control("EDIT", caption, WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, 0, bounds)
    }
    fn combo(&self, caption: &str, id: usize, bounds: (i32, i32, i32, i32)) -> HWND {
        let hwnd = self.control("COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWN as u32 | CBS_AUTOHSCROLL as u32,
            0, id, bounds);
        set(hwnd, caption);
        hwnd
    }
    fn button(&self, caption: &str, id: usize, bounds: (i32, i32, i32, i32)) -> HWND {
        self.control("BUTTON", caption, WS_TABSTOP | BS_PUSHBUTTON as u32, 0, id, bounds)
    }
}

fn browse(hwnd: HWND, title: &str) -> Option<String> {
    let mut buffer = vec![0u16; 32768];
    let filter: Vec<u16> = "Executable (*.exe)\0*.exe\0\0".encode_utf16().collect();
    let title = wide(title);
    let mut dialog: OPENFILENAMEW = unsafe { mem::zeroed() };
    dialog.lStructSize = mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = hwnd;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.nFilterIndex = 1;
    dialog.lpstrFile = buffer.as_mut_ptr();
    dialog.nMaxFile = buffer.len() as u32;
    dialog.lpstrTitle = title.as_ptr();
    dialog.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR;
    (unsafe { GetOpenFileNameW(&mut dialog) } != 0).then(|| from_wide(&buffer))
}

fn tray(hwnd: HWND, add: bool) -> bool {
    unsafe {
        let mut data: NOTIFYICONDATAW = mem::zeroed();
        data.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        if add {
            data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            data.uCallbackMessage = WM_TRAY;
            data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
            let tip = wide(TITLE);
            data.szTip[..tip.len()].copy_from_slice(&tip);
        }
        Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &data) != 0
    }
}

fn show(hwnd: HWND) {
    unsafe { ShowWindow(hwnd, SW_RESTORE); SetForegroundWindow(hwnd); }
}

impl Ui {
    fn new(hwnd: HWND, dpi: i32, mut config: Config, loaded: bool) -> Self {
        let layout = Layout { hwnd, dpi };
        layout.label("mVolt+ 可执行文件", (18, 14, 680, 20));
        let mvolt = layout.control("EDIT", &config.mvolt, WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_MVOLT, (18, 37, 579, 28));
        layout.button("浏览…", ID_BROWSE_MVOLT, (607, 37, 91, 28));
        layout.label("Default Profile（退出绑定应用后恢复）", (18, 76, 342, 20));
        let default_profile = layout.combo(&config.default_profile, ID_DEFAULT_PROFILE, (18, 99, 330, 250));
        layout.label("GPU ID（留空使用适配器 0）", (366, 76, 332, 20));
        let gpu_id = layout.control("EDIT", &config.gpu_id, WS_TABSTOP | ES_AUTOHSCROLL as u32, WS_EX_CLIENTEDGE, ID_GPU_ID, (366, 99, 231, 28));
        layout.button("刷新 Profile", ID_REFRESH_PROFILES, (607, 99, 91, 28));
        let profile_status = layout.label("请选择 mVolt+.exe 后自动读取 Profile", (18, 133, 680, 20));
        layout.label("应用绑定 · 列表越靠上优先级越高", (18, 159, 680, 20));
        let list = layout.control("LISTBOX", "", WS_TABSTOP | WS_VSCROLL | WS_HSCROLL | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32,
            WS_EX_CLIENTEDGE, ID_LIST, (18, 182, 579, 127));
        layout.button("上移", ID_UP, (607, 182, 91, 29));
        layout.button("下移", ID_DOWN, (607, 219, 91, 29));
        layout.button("删除", ID_DELETE, (607, 256, 91, 29));
        layout.label("EXE 路径或文件名（例如 bf6.exe）", (18, 320, 680, 20));
        let exe = layout.edit("", (18, 343, 579, 28));
        layout.button("浏览…", ID_BROWSE_GAME, (607, 343, 91, 28));
        layout.label("应用专用 Profile 名称", (18, 382, 680, 20));
        let profile = layout.combo("", ID_PROFILE, (18, 405, 440, 250));
        layout.button("添加", ID_ADD, (470, 405, 109, 28));
        layout.button("更新选中项", ID_UPDATE, (589, 405, 109, 28));
        layout.button("保存配置", ID_SAVE, (18, 451, 144, 34));
        let pause_button = layout.button("暂停自动切换", ID_PAUSE, (174, 451, 143, 34));
        layout.button("重新应用", ID_REAPPLY, (329, 451, 119, 34));
        layout.button("隐藏到托盘", ID_HIDE, (460, 451, 125, 34));
        layout.button("退出", ID_EXIT, (597, 451, 101, 34));

        layout.label("登录自启动（管理员权限 · 后台驻留）", (18, 502, 680, 20));
        layout.button("设置 / 更新自启动", ID_STARTUP_ENABLE, (18, 526, 177, 30));
        layout.button("取消自启动", ID_STARTUP_DISABLE, (205, 526, 126, 30));
        let startup_text = layout.label("正在查询自启动任务…", (344, 532, 354, 40));

        let monitor_text = layout.label("正在初始化进程监控…", (18, 578, 680, 21));
        let target_text = layout.label("", (18, 603, 680, 23));
        let detail_text = layout.control("EDIT", "", ES_MULTILINE as u32 | ES_READONLY as u32 | ES_AUTOVSCROLL as u32 | WS_VSCROLL,
            WS_EX_CLIENTEDGE, 0, (18, 630, 680, 75));
        let saved = if loaded && config::validate(&mut config).is_ok() { Some(config.clone()) } else { None };
        let monitor = Monitor::new(hwnd as usize, saved.clone());
        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        unsafe {
            ChangeWindowMessageFilterEx(hwnd, WM_TRAY, MSGFLT_ALLOW, null_mut());
            ChangeWindowMessageFilterEx(hwnd, WM_SHOW_APP, MSGFLT_ALLOW, null_mut());
            if taskbar_created != 0 { ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, null_mut()); }
        }
        let mut ui = Self {
            hwnd, mvolt, gpu_id, default_profile, list, exe, profile, profile_status,
            profile_names: Vec::new(), profile_source: None, profile_pending: None,
            pause_button, startup_text,
            monitor_text, target_text, detail_text, rules: config.rules, saved, monitor,
            tray: tray(hwnd, true), taskbar_created, startup_busy: false,
            startup_result: Arc::new(Mutex::new(None)),
        };
        ui.refresh_list(None);
        ui.refresh_status();
        ui.refresh_pause();
        let _ = ui.startup(startup::Action::Query);
        ui
    }

    fn update_profile_names(&mut self, names: Vec<String>) {
        if self.profile_names == names { return; }
        for combo in [self.default_profile, self.profile] {
            let current = text(combo);
            unsafe {
                SendMessageW(combo, CB_RESETCONTENT, 0, 0);
                for name in &names {
                    SendMessageW(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
                }
            }
            // Preserve existing rules, including names removed in mVolt+.
            set(combo, &current);
        }
        self.profile_names = names;
    }

    fn load_profile_names(&mut self) {
        let Some(source) = self.profile_source.as_ref() else { return; };
        let vbios = source.vbios.clone();
        match source.names() {
            Ok(names) => {
                let message = if names.is_empty() {
                    format!("当前 GPU / VBIOS {vbios} 尚无已保存的 Profile")
                } else {
                    format!("已读取 {} 个 Profile · VBIOS {vbios}", names.len())
                };
                self.update_profile_names(names);
                set(self.profile_status, &message);
            }
            Err(message) => {
                self.update_profile_names(Vec::new());
                set(self.profile_status, &message);
            }
        }
    }

    fn refresh_profiles(&mut self, force: bool) {
        let request = match profiles::Request::new(&text(self.mvolt), &text(self.gpu_id)) {
            Ok(request) => request,
            Err(message) => {
                self.profile_source = None;
                self.profile_pending = None;
                self.update_profile_names(Vec::new());
                set(self.profile_status, &message);
                return;
            }
        };
        if self.profile_pending.as_ref() == Some(&request) { return; }
        if !force && self.profile_source.as_ref().is_some_and(|source| source.request == request) {
            // Read current contents when opening the dropdown, not on a timer.
            self.load_profile_names();
            return;
        }
        self.profile_source = None;
        self.update_profile_names(Vec::new());
        self.profile_pending = Some(request.clone());
        set(self.profile_status, "正在识别当前 GPU 并读取 Profile…");
        self.monitor.discover_profiles(request);
    }

    fn profile_discovered(&mut self) {
        let result = self.monitor.profile_result.lock().unwrap().take();
        let Some(result) = result else { return; };
        if self.profile_pending.as_ref() != Some(&result.request) { return; }
        self.profile_pending = None;
        let current = profiles::Request::new(&text(self.mvolt), &text(self.gpu_id));
        if current.as_ref().ok() != Some(&result.request) {
            self.refresh_profiles(false);
            return;
        }
        match result.result {
            Ok(source) => {
                self.profile_source = Some(source);
                self.load_profile_names();
            }
            Err(message) => {
                self.update_profile_names(Vec::new());
                set(self.profile_status, &format!("Profile 读取失败：{message}"));
            }
        }
    }

    fn show_settings(&mut self) {
        show(self.hwnd);
        self.refresh_profiles(false);
    }

    fn selected(&self) -> Option<usize> {
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, 0, 0) };
        (index >= 0 && (index as usize) < self.rules.len()).then_some(index as usize)
    }

    fn refresh_list(&mut self, selected: Option<usize>) {
        unsafe {
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            let mut longest = 0;
            for (i, rule) in self.rules.iter().enumerate() {
                let line = format!("{}. {}  →  {}", i + 1, rule.exe, rule.profile);
                longest = longest.max(line.encode_utf16().count());
                SendMessageW(self.list, LB_ADDSTRING, 0, wide(&line).as_ptr() as isize);
            }
            SendMessageW(self.list, LB_SETHORIZONTALEXTENT, scale((longest.min(30000) as i32) * 11, dpi()) as usize, 0);
            if let Some(index) = selected { SendMessageW(self.list, LB_SETCURSEL, index, 0); }
        }
        self.fill_selected();
    }

    fn fill_selected(&self) {
        if let Some(index) = self.selected() {
            set(self.exe, &self.rules[index].exe);
            set(self.profile, &self.rules[index].profile);
        } else {
            set(self.exe, "");
            set(self.profile, "");
        }
    }

    fn edited_rule(&self, except: Option<usize>) -> Result<Rule, String> {
        let mut rule = Rule { exe: text(self.exe), profile: text(self.profile) };
        config::validate_rule(&mut rule)?;
        if self.rules.iter().enumerate().any(|(i, existing)| Some(i) != except && equal(&existing.exe, &rule.exe)) {
            return Err("该 EXE 已存在绑定，请选择该条目并更新。".into());
        }
        Ok(rule)
    }

    fn save(&mut self) -> Result<(), String> {
        let mut config = Config {
            mvolt: text(self.mvolt), default_profile: text(self.default_profile), gpu_id: text(self.gpu_id),
            rules: self.rules.clone(), enabled: self.saved.as_ref().is_none_or(|config| config.enabled),
        };
        config::validate(&mut config)?;
        config::save(&config)?;
        self.rules = config.rules.clone();
        set(self.mvolt, &config.mvolt);
        set(self.default_profile, &config.default_profile);
        set(self.gpu_id, &config.gpu_id);
        let selection = self.selected();
        self.refresh_list(selection);
        self.saved = Some(config.clone());
        self.monitor.configure(config);
        self.refresh_pause();
        Ok(())
    }

    fn refresh_pause(&self) {
        set(self.pause_button, if self.saved.as_ref().is_none_or(|config| config.enabled) {
            "暂停自动切换"
        } else { "恢复自动切换" });
    }

    fn toggle_pause(&mut self) -> Result<(), String> {
        let mut config = self.saved.clone().ok_or("请先保存配置")?;
        config.enabled = !config.enabled;
        config::save(&config)?;
        self.saved = Some(config.clone());
        self.monitor.configure(config);
        self.refresh_pause();
        Ok(())
    }

    fn startup(&mut self, action: startup::Action) -> Result<(), String> {
        if self.startup_busy { return Err("自启动任务操作正在进行，请稍候。".into()); }
        if matches!(action, startup::Action::Enable) && self.saved.is_none() {
            return Err("请先保存有效的配置，再启用自启动。".into());
        }
        self.startup_busy = true;
        set(self.startup_text, "正在处理自启动任务…");
        let result = self.startup_result.clone();
        let hwnd = self.hwnd as usize;
        thread::spawn(move || {
            *result.lock().unwrap() = Some(startup::execute(action));
            unsafe { PostMessageW(hwnd as _, WM_STARTUP_STATUS, 0, 0); }
        });
        Ok(())
    }

    fn refresh_startup(&mut self) {
        let result = self.startup_result.lock().unwrap().take();
        if let Some(result) = result {
            self.startup_busy = false;
            match result {
                Ok(message) => set(self.startup_text, &message),
                Err(message) => {
                    set(self.startup_text, "自启动操作失败");
                    error(self.hwnd, &message);
                }
            }
        }
    }

    fn refresh_status(&self) {
        let status = self.monitor.status.lock().unwrap().clone();
        if !status.monitor.is_empty() { set(self.monitor_text, &status.monitor); }
        set(self.target_text, &format!("目标 Profile：{}", status.target));
        if !status.detail.is_empty() { set(self.detail_text, &status.detail); }
    }

    fn hide(&self) {
        if self.tray { unsafe { ShowWindow(self.hwnd, SW_HIDE); } }
        else { unsafe { ShowWindow(self.hwnd, SW_MINIMIZE); } }
    }

    fn command(&mut self, id: usize) -> Result<(), String> {
        match id {
            ID_BROWSE_MVOLT => {
                if let Some(path) = browse(self.hwnd, "选择 mVolt+.exe") {
                    set(self.mvolt, &path);
                    self.refresh_profiles(false);
                }
            }
            ID_REFRESH_PROFILES => self.refresh_profiles(true),
            ID_BROWSE_GAME => { if let Some(path) = browse(self.hwnd, "选择游戏 EXE") { set(self.exe, &path); } }
            ID_LIST => self.fill_selected(),
            ID_ADD => {
                let rule = self.edited_rule(None)?;
                self.rules.push(rule);
                self.refresh_list(Some(self.rules.len() - 1));
            }
            ID_UPDATE => {
                let index = self.selected().ok_or("请先选中一条绑定")?;
                self.rules[index] = self.edited_rule(Some(index))?;
                self.refresh_list(Some(index));
            }
            ID_DELETE => {
                if let Some(index) = self.selected() {
                    self.rules.remove(index);
                    let next = (!self.rules.is_empty()).then(|| index.min(self.rules.len() - 1));
                    self.refresh_list(next);
                }
            }
            ID_UP | ID_DOWN => {
                if let Some(index) = self.selected() {
                    let next = if id == ID_UP { index.checked_sub(1) } else { (index + 1 < self.rules.len()).then_some(index + 1) };
                    if let Some(next) = next {
                        self.rules.swap(index, next);
                        self.refresh_list(Some(next));
                    }
                }
            }
            ID_SAVE => self.save()?,
            ID_PAUSE => self.toggle_pause()?,
            ID_REAPPLY => self.monitor.reapply(),
            ID_STARTUP_ENABLE => self.startup(startup::Action::Enable)?,
            ID_STARTUP_DISABLE => self.startup(startup::Action::Disable)?,
            ID_HIDE => self.hide(),
            ID_EXIT => unsafe { DestroyWindow(self.hwnd); },
            _ => {}
        }
        Ok(())
    }

    fn tray_menu(&mut self) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() { show(self.hwnd); return; }
            AppendMenuW(menu, MF_STRING, 1, wide("打开设置").as_ptr());
            AppendMenuW(menu, MF_STRING, 2, wide("重新应用").as_ptr());
            AppendMenuW(menu, MF_STRING, 3, wide(if self.saved.as_ref().is_none_or(|config| config.enabled) {
                "暂停自动切换"
            } else { "恢复自动切换" }).as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, 4, wide("退出").as_ptr());
            let mut point: POINT = mem::zeroed();
            GetCursorPos(&mut point);
            SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, point.x, point.y, 0, self.hwnd, null());
            DestroyMenu(menu);
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            match command {
                1 => self.show_settings(),
                2 => self.monitor.reapply(),
                3 => { if let Err(message) = self.toggle_pause() { error(self.hwnd, &message); } }
                4 => { DestroyWindow(self.hwnd); }
                _ => {}
            }
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_DESTROY => { tray(hwnd, false); PostQuitMessage(0); return 0; }
        WM_SHOW_APP => {
            UI.with(|state| {
                if let Ok(mut state) = state.try_borrow_mut() {
                    if let Some(ui) = state.as_mut() { ui.show_settings(); }
                }
            });
            return 0;
        }
        WM_COMMAND => {
            let id = wparam & 0xffff;
            let notification = (wparam >> 16) & 0xffff;
            if (matches!(id, ID_MVOLT | ID_GPU_ID) && notification == EN_KILLFOCUS as usize)
                || (matches!(id, ID_DEFAULT_PROFILE | ID_PROFILE) && notification == CBN_DROPDOWN as usize)
            {
                UI.with(|state| {
                    if let Ok(mut state) = state.try_borrow_mut() {
                        if let Some(ui) = state.as_mut() { ui.refresh_profiles(false); }
                    }
                });
                return 0;
            }
            if !matches!(id, ID_BROWSE_MVOLT | ID_LIST | ID_BROWSE_GAME | ID_ADD | ID_UPDATE | ID_DELETE | ID_UP | ID_DOWN
                | ID_SAVE | ID_REAPPLY | ID_HIDE | ID_EXIT | ID_PAUSE | ID_STARTUP_ENABLE | ID_STARTUP_DISABLE | ID_REFRESH_PROFILES)
                || (id == ID_LIST && notification != LBN_SELCHANGE as usize) || (id != ID_LIST && notification != 0) {
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            UI.with(|state| {
                if let Ok(mut state) = state.try_borrow_mut() {
                    if let Some(ui) = state.as_mut() {
                        if let Err(message) = ui.command(id) { error(hwnd, &message); }
                        if id != ID_EXIT { ui.refresh_status(); }
                    }
                }
            });
            return 0;
        }
        WM_CLOSE | WM_STATUS | WM_TRAY | WM_STARTUP_STATUS | WM_PROFILES | WM_POWERBROADCAST => {
            UI.with(|state| {
                if let Ok(mut state) = state.try_borrow_mut() {
                    if let Some(ui) = state.as_mut() {
                        match message {
                            WM_CLOSE => ui.hide(),
                            WM_STATUS => ui.refresh_status(),
                            WM_STARTUP_STATUS => ui.refresh_startup(),
                            WM_PROFILES => ui.profile_discovered(),
                            // PBT_APMRESUMEAUTOMATIC: reapply after sleep/hibernate.
                            WM_POWERBROADCAST if wparam == 0x12 => ui.monitor.reapply(),
                            WM_TRAY => match lparam as u32 {
                                WM_LBUTTONUP | WM_LBUTTONDBLCLK => ui.show_settings(),
                                WM_RBUTTONUP => ui.tray_menu(),
                                _ => {}
                            },
                            _ => {}
                        }
                    }
                }
            });
            return if message == WM_POWERBROADCAST { 1 } else { 0 };
        }
        _ => {}
    }
    let handled = UI.with(|state| {
        if let Ok(mut state) = state.try_borrow_mut() {
            if let Some(ui) = state.as_mut() {
                if message == ui.taskbar_created && message != 0 {
                    ui.tray = tray(hwnd, true);
                    if !ui.tray { show(hwnd); }
                    return true;
                }
            }
        }
        false
    });
    if handled { 0 } else { DefWindowProcW(hwnd, message, wparam, lparam) }
}

pub fn run() {
    unsafe {
        let background = env::args_os().any(|arg| arg == "--tray");
        let mutex = CreateMutexW(null(), 0, wide("Local\\mVoltProfileSwitcher.0.1").as_ptr());
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let _mutex = match Handle::new(mutex) { Ok(handle) => handle, Err(e) => { error(null_mut(), &e.to_string()); return; } };
        if existed {
            if !background {
                let window = FindWindowW(wide(CLASS).as_ptr(), null());
                if !window.is_null() { PostMessageW(window, WM_SHOW_APP, 0, 0); }
            }
            return;
        }
        SetProcessDPIAware();
        let dpi = dpi();
        let instance = GetModuleHandleW(null());
        let class_name = wide(CLASS);
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (6usize) as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 { error(null_mut(), &std::io::Error::last_os_error().to_string()); return; }
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rect = RECT { left: 0, top: 0, right: scale(716, dpi), bottom: scale(722, dpi) };
        AdjustWindowRectEx(&mut rect, style, 0, 0);
        let hwnd = CreateWindowExW(0, class_name.as_ptr(), wide(TITLE).as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT,
            rect.right - rect.left, rect.bottom - rect.top, null_mut(), null_mut(), instance, null());
        if hwnd.is_null() { error(null_mut(), &std::io::Error::last_os_error().to_string()); return; }
        let (mut config, loaded) = match config::load() {
            Ok(config) => (config, true),
            Err(message) => { error(hwnd, &message); (Config::default(), false) }
        };
        let valid = loaded && config::validate(&mut config).is_ok();
        let ui = Ui::new(hwnd, dpi, config, loaded);
        let hidden = valid && ui.tray && background;
        UI.with(|state| *state.borrow_mut() = Some(ui));
        if !hidden {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            UI.with(|state| {
                if let Some(ui) = state.borrow_mut().as_mut() { ui.refresh_profiles(false); }
            });
        }
        let mut message: MSG = mem::zeroed();
        loop {
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result <= 0 { break; }
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        UI.with(|state| { if let Some(mut ui) = state.borrow_mut().take() { ui.monitor.stop(); } });
    }
}
