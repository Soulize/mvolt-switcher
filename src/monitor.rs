use crate::{config::{normalized_path, Config}, profiles, win::{equal, from_wide, Handle, mvolt_cli}};
use serde::Deserialize;
use std::{
    io, mem, path::Path,
    sync::{atomic::{AtomicU8, AtomicBool, Ordering}, mpsc::{self, Receiver, Sender}, Arc, Mutex, RwLock},
    thread::{self, JoinHandle}, time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_NO_MORE_FILES},
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS},
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    },
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const WM_STATUS: u32 = WM_APP + 1;
pub const WM_PROFILES: u32 = WM_APP + 5;
const HEALTHY_SCAN: Duration = Duration::from_secs(30);
const FALLBACK_SCAN: Duration = Duration::from_secs(1);
const RETRY_DELAY: Duration = Duration::from_secs(8);

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub monitor: String,
    pub target: String,
    pub detail: String,
}

enum Event {
    Configure(Config),
    Wake,
    Reapply,
    DiscoverProfiles(profiles::Request),
    Stop,
}

pub struct ProfileResult {
    pub request: profiles::Request,
    pub result: Result<profiles::Source, String>,
}

pub struct Monitor {
    tx: Sender<Event>,
    pub status: Arc<Mutex<Status>>,
    pub profile_result: Arc<Mutex<Option<ProfileResult>>>,
    worker: Option<JoinHandle<()>>,
}

impl Monitor {
    pub fn new(hwnd: usize, initial: Option<Config>) -> Self {
        let (tx, rx) = mpsc::channel();
        let names = Arc::new(RwLock::new(Vec::<String>::new()));
        let ready = Arc::new(AtomicU8::new(0));
        let pending = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status::default()));
        let session = session_id(unsafe { GetCurrentProcessId() });
        for (class, flag) in [("Win32_ProcessStartTrace", 1), ("Win32_ProcessStopTrace", 2)] {
            let tx = tx.clone();
            let names = names.clone();
            let ready = ready.clone();
            let pending = pending.clone();
            thread::spawn(move || watch(class, flag, session, tx, names, ready, pending));
        }
        let worker_status = status.clone();
        let profile_result = Arc::new(Mutex::new(None));
        let worker_profiles = profile_result.clone();
        let worker = thread::spawn(move || {
            Engine::new(hwnd, worker_status, names, ready, session).run(rx, initial, pending, worker_profiles);
        });
        Self { tx, status, profile_result, worker: Some(worker) }
    }

    pub fn configure(&self, config: Config) { let _ = self.tx.send(Event::Configure(config)); }
    pub fn reapply(&self) { let _ = self.tx.send(Event::Reapply); }
    pub fn discover_profiles(&self, request: profiles::Request) {
        let _ = self.tx.send(Event::DiscoverProfiles(request));
    }
    pub fn stop(&mut self) {
        let _ = self.tx.send(Event::Stop);
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ProcessTrace {
    process_name: String,
    #[serde(rename = "SessionID")]
    session_id: u32,
}

fn watch(class: &str, flag: u8, session: Option<u32>, tx: Sender<Event>,
    names: Arc<RwLock<Vec<String>>>, ready: Arc<AtomicU8>, pending: Arc<AtomicBool>) {
    let query = match session {
        Some(id) => format!("SELECT ProcessName, SessionID FROM {class} WHERE SessionID = {id}"),
        None => format!("SELECT ProcessName, SessionID FROM {class}"),
    };
    loop {
        let subscription = (|| -> Result<(), String> {
            let connection = wmi::WMIConnection::new().map_err(|e| e.to_string())?;
            let events = connection.raw_notification::<ProcessTrace>(&query).map_err(|e| e.to_string())?;
            ready.fetch_or(flag, Ordering::Release);
            if tx.send(Event::Wake).is_err() { return Ok(()); }
            for event in events {
                let event = event.map_err(|e| e.to_string())?;
                if session.is_some_and(|id| id != event.session_id) { continue; }
                let matched = names.read().unwrap().iter().any(|name| equal(name, &event.process_name));
                if matched && !pending.swap(true, Ordering::AcqRel) && tx.send(Event::Wake).is_err() {
                    return Ok(());
                }
            }
            Err("WMI subscription ended".into())
        })();
        ready.fetch_and(!flag, Ordering::Release);
        if tx.send(Event::Wake).is_err() || subscription.is_ok() { return; }
        thread::sleep(Duration::from_secs(5));
    }
}

fn session_id(pid: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

fn process_path(pid: u32) -> io::Result<String> {
    let process = Handle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
    let mut path = vec![0u16; 32768];
    let mut length = path.len() as u32;
    if unsafe { QueryFullProcessImageNameW(process.get(), 0, path.as_mut_ptr(), &mut length) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(normalized_path(&String::from_utf16_lossy(&path[..length as usize])))
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    profile: String,
    reason: String,
}

fn select(config: &Config, session: Option<u32>) -> Result<Target, String> {
    let default = || Target { profile: config.default_profile.clone(), reason: "Default".into() };
    if config.rules.is_empty() { return Ok(default()); }
    let snapshot = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
        .map_err(|e| format!("进程枚举失败：{e}"))?;
    let mut entry: PROCESSENTRY32W = unsafe { mem::zeroed() };
    entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut result = unsafe { Process32FirstW(snapshot.get(), &mut entry) };
    let mut best = config.rules.len();
    let mut unknown: Option<(usize, String)> = None;
    while result != 0 {
        let name = from_wide(&entry.szExeFile);
        let pid = entry.th32ProcessID;
        if config.rules[..best].iter().any(|rule| equal(rule.filename(), &name))
            && (session.is_none() || session_id(pid) == session)
        {
            let mut path: Option<Result<String, String>> = None;
            for (index, rule) in config.rules[..best].iter().enumerate() {
                if !equal(rule.filename(), &name) { continue; }
                if !rule.is_path() {
                    best = index;
                    break;
                }
                let path = path.get_or_insert_with(|| process_path(pid).map_err(|e| e.to_string()));
                match path {
                    Ok(actual) => {
                        let matches = equal(&rule.exe, actual) || std::fs::canonicalize(&*actual)
                            .ok().is_some_and(|resolved| equal(&rule.exe, &normalized_path(&resolved.to_string_lossy())));
                        if matches { best = index; break; }
                    }
                    Err(error) => {
                        if unknown.as_ref().is_none_or(|(previous, _)| index < *previous) {
                            unknown = Some((index, format!("无法读取 {name} 的完整路径：{error}")));
                        }
                    }
                }
            }
        }
        if best == 0 { break; }
        result = unsafe { Process32NextW(snapshot.get(), &mut entry) };
    }
    if result == 0 && unsafe { GetLastError() } != ERROR_NO_MORE_FILES {
        return Err(format!("进程枚举中断：{}", io::Error::last_os_error()));
    }
    if let Some((index, message)) = unknown {
        if index < best { return Err(message); }
    }
    Ok(config.rules.get(best).map(|rule| Target { profile: rule.profile.clone(), reason: rule.filename().to_owned() }).unwrap_or_else(default))
}

fn cli(config: &Config, args: &[&str]) -> Result<Vec<u8>, String> {
    mvolt_cli(Path::new(&config.mvolt), &config.gpu_id, args)
}

fn verify(config: &Config, profile: &str) -> Result<bool, String> {
    let output = cli(config, &["--status"])?;
    let text = String::from_utf8_lossy(&output);
    let status: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}').trim())
        .map_err(|e| format!("无法读取 mVolt+ 状态：{e}"))?;
    Ok(status.get("active_profile").and_then(|v| v.as_str()).is_some_and(|active| equal(active, profile)))
}

struct Engine {
    hwnd: usize,
    status: Arc<Mutex<Status>>,
    names: Arc<RwLock<Vec<String>>>,
    ready: Arc<AtomicU8>,
    session: Option<u32>,
    config: Option<Config>,
    target: Option<Target>,
    applied: Option<String>,
    attempts: u8,
    retry: Option<Instant>,
    scan_failed: bool,
}

impl Engine {
    fn new(hwnd: usize, status: Arc<Mutex<Status>>, names: Arc<RwLock<Vec<String>>>, ready: Arc<AtomicU8>, session: Option<u32>) -> Self {
        Self { hwnd, status, names, ready, session, config: None, target: None, applied: None, attempts: 0, retry: None, scan_failed: false }
    }

    fn publish(&self, target: &str, detail: &str) {
        let monitor = match &self.config {
            Some(config) if !config.enabled => "自动切换已暂停",
            None => "尚未启用",
            _ if self.ready.load(Ordering::Acquire) == 3 => "WMI 事件监控 · 30 秒校验",
            _ => "进程扫描 · 1 秒（WMI 初始化或不可用）",
        };
        let next = Status { monitor: monitor.into(), target: target.into(), detail: detail.into() };
        let mut status = self.status.lock().unwrap();
        if *status != next {
            *status = next;
            drop(status);
            unsafe { PostMessageW(self.hwnd as _, WM_STATUS, 0, 0); }
        }
    }

    fn configure(&mut self, config: Option<Config>) {
        let mut names = self.names.write().unwrap();
        names.clear();
        if let Some(config) = config.as_ref().filter(|config| config.enabled) {
            for rule in &config.rules {
                if !names.iter().any(|name| equal(name, rule.filename())) { names.push(rule.filename().to_owned()); }
            }
        }
        drop(names);
        self.config = config;
        self.target = None;
        self.applied = None;
        self.attempts = 0;
        self.retry = None;
        self.scan_failed = false;
    }

    fn reconcile(&mut self, force: bool) {
        let Some(config) = &self.config else {
            self.publish("等待配置", "请选择 mVolt+、Default Profile，然后保存。");
            return;
        };
        if !config.enabled {
            self.publish("暂停", "保留当前 GPU 设置。恢复自动切换后重新检查运行中的应用。");
            return;
        }
        let target = match select(config, self.session) {
            Ok(target) => { self.scan_failed = false; target }
            Err(error) => {
                self.scan_failed = true;
                self.publish("等待进程状态", &error);
                return;
            }
        };
        let display = format!("{}  →  {}", target.reason, target.profile);
        let changed = self.target.as_ref().is_none_or(|old| !equal(&old.profile, &target.profile));
        if changed || force {
            self.attempts = 0;
            self.retry = None;
        }
        self.target = Some(target.clone());
        if !force && self.applied.as_ref().is_some_and(|profile| equal(profile, &target.profile)) {
            self.publish(&display, "已应用，并通过 --status 验证。");
            return;
        }
        if self.attempts >= 2 || self.retry.is_some_and(|due| due > Instant::now()) {
            let detail = self.status.lock().unwrap().detail.clone();
            self.publish(&display, &detail);
            return;
        }
        self.attempts += 1;
        self.retry = None;
        self.applied = None;
        self.publish(&display, "正在应用 mVolt+ Profile…");
        // Skip a redundant GPU write when startup or a configuration change
        // finds that the requested profile is already active.
        let result = if !force && changed && matches!(verify(config, &target.profile), Ok(true)) {
            Ok(())
        } else {
            cli(config, &["--profile", &target.profile]).and_then(|_| {
                match verify(config, &target.profile) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err("应用命令返回成功，但 --status 未确认目标 Profile".into()),
                    Err(error) => Err(format!("状态验证失败：{error}")),
                }
            })
        };
        match result {
            Ok(()) => {
                self.publish(&display, "已应用，并通过 --status 验证。");
                self.applied = Some(target.profile);
            }
            Err(error) => {
                let detail = if self.attempts < 2 {
                    self.retry = Some(Instant::now() + RETRY_DELAY);
                    format!("{error}；8 秒后自动重试一次。")
                } else {
                    format!("{error}；请检查配置后点击重新应用。")
                };
                self.publish(&display, &detail);
            }
        }
    }

    fn run(mut self, rx: Receiver<Event>, initial: Option<Config>, pending: Arc<AtomicBool>, profile_result: Arc<Mutex<Option<ProfileResult>>>) {
        self.configure(initial);
        self.reconcile(false);
        loop {
            let mut delay = if self.ready.load(Ordering::Acquire) == 3 && !self.scan_failed { HEALTHY_SCAN } else { FALLBACK_SCAN };
            if self.config.as_ref().is_none_or(|config| !config.enabled) { delay = HEALTHY_SCAN; }
            if !self.scan_failed {
                if let Some(retry) = self.retry { delay = delay.min(retry.saturating_duration_since(Instant::now())); }
            }
            let first = match rx.recv_timeout(delay) {
                Ok(event) => Some(event),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let mut force = false;
            let mut discovery = None;
            for event in first.into_iter().chain(rx.try_iter()) {
                match event {
                    Event::Configure(config) => self.configure(Some(config)),
                    Event::Wake => {}
                    Event::Reapply => force = true,
                    Event::DiscoverProfiles(request) => discovery = Some(request),
                    Event::Stop => return,
                }
            }
            // Clear before taking a snapshot, so events during the snapshot
            // enqueue another wake instead of being lost.
            pending.store(false, Ordering::Release);
            self.reconcile(force);
            if let Some(request) = discovery {
                let result = profiles::discover(request.clone());
                *profile_result.lock().unwrap() = Some(ProfileResult { request, result });
                unsafe { PostMessageW(self.hwnd as _, WM_PROFILES, 0, 0); }
            }
        }
    }
}
