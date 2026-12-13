use std::{ffi::OsStr, io::{self, Read}, os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt},
    path::Path, process::{Command, Stdio}, thread};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Globalization::CompareStringOrdinal,
    System::Threading::{WaitForSingleObject, CREATE_NO_WINDOW},
};

pub fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain(Some(0)).collect()
}

pub fn from_wide(value: &[u16]) -> String {
    let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

pub fn equal(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() { return a.eq_ignore_ascii_case(b); }
    let a = wide(a);
    let b = wide(b);
    unsafe { CompareStringOrdinal(a.as_ptr(), -1, b.as_ptr(), -1, 1) == 2 }
}

pub struct Handle(HANDLE);

impl Handle {
    pub fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
    pub fn get(&self) -> HANDLE { self.0 }
}

impl Drop for Handle {
    fn drop(&mut self) { unsafe { CloseHandle(self.0); } }
}

// Wait on the native child process handle, draining both pipes concurrently.
pub fn run_cli(exe: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = Command::new(exe);
    if let Some(dir) = exe.parent() { command.current_dir(dir); }
    let mut child = command.args(args).creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("{} 启动失败：{e}", exe.display()))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    fn read(mut stream: impl Read) -> io::Result<Vec<u8>> {
        let mut output = Vec::new();
        stream.read_to_end(&mut output)?;
        Ok(output)
    }
    let out = thread::spawn(move || read(stdout));
    let err = thread::spawn(move || read(stderr));
    let wait = unsafe { WaitForSingleObject(child.as_raw_handle().cast(), 30_000) };
    if wait != WAIT_OBJECT_0 {
        let message = if wait == WAIT_TIMEOUT { "命令超过 30 秒".to_owned() }
            else { format!("等待命令失败：{}", io::Error::last_os_error()) };
        let _ = child.kill();
        let _ = child.wait();
        return Err(message);
    }
    let exit = child.wait().map_err(|e| e.to_string())?;
    let output = out.join().map_err(|_| "stdout 读取线程失败")?.map_err(|e| e.to_string())?;
    let errors = err.join().map_err(|_| "stderr 读取线程失败")?.map_err(|e| e.to_string())?;
    if !exit.success() {
        let message = if errors.is_empty() { &output } else { &errors };
        let text: String = String::from_utf8_lossy(message).trim().chars().take(500).collect();
        return Err(format!("{} 退出码 {}：{}", exe.display(), exit.code().unwrap_or(-1), text));
    }
    Ok(output)
}

pub fn mvolt_cli(exe: &Path, gpu_id: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = Vec::with_capacity(args.len() + 2);
    if !gpu_id.is_empty() {
        command.extend(["--gpu-id", gpu_id]);
    }
    command.extend_from_slice(args);
    run_cli(exe, &command)
}
