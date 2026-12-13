use crate::{config, win::run_cli};
use std::{env, fs, io::Write, path::PathBuf};

#[derive(Clone, Copy)]
pub enum Action {
    Query,
    Enable,
    Disable,
}

fn system_exe(name: &str) -> Result<PathBuf, String> {
    let root = env::var_os("SystemRoot").ok_or("无法获取 SystemRoot")?;
    Ok(PathBuf::from(root).join("System32").join(name))
}

fn current_sid() -> Result<String, String> {
    let output = run_cli(&system_exe("whoami.exe")?, &["/user", "/fo", "csv", "/nh"])?;
    // SIDs are ASCII regardless of the system's output code page.
    String::from_utf8_lossy(&output).split('"')
        .find(|part| part.starts_with("S-1-") && part[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        .map(str::to_owned).ok_or_else(|| "无法识别当前用户 SID".into())
}

fn xml_escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

fn query(schtasks: &std::path::Path, task: &str) -> String {
    match run_cli(schtasks, &["/Query", "/TN", task, "/XML"]) {
        Ok(_) => "已注册登录自启动任务".into(),
        Err(_) => "未检测到登录自启动任务".into(),
    }
}

pub fn execute(action: Action) -> Result<String, String> {
    let sid = current_sid()?;
    let schtasks = system_exe("schtasks.exe")?;
    let task = format!(r"\mVoltProfileSwitcher-{sid}");
    match action {
        Action::Query => Ok(query(&schtasks, &task)),
        Action::Disable => {
            run_cli(&schtasks, &["/Delete", "/TN", &task, "/F"])?;
            Ok("已取消登录自启动".into())
        }
        Action::Enable => {
            let exe = env::current_exe().map_err(|e| e.to_string())?;
            let command = xml_escape(&exe.to_string_lossy());
            let working_directory = xml_escape(&exe.parent().ok_or("无法获取程序目录")?.to_string_lossy());
            let xml = format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>mVolt+ Profile Switcher</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId><Delay>PT5S</Delay></LogonTrigger></Triggers>
  <Principals><Principal id="User"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="User"><Exec><Command>{command}</Command><Arguments>--tray</Arguments><WorkingDirectory>{working_directory}</WorkingDirectory></Exec></Actions>
</Task>"#);
            let path = config::file()?.with_file_name(format!("startup-{}.xml", std::process::id()));
            fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            let result = (|| -> Result<(), String> {
                let mut file = fs::File::create(&path).map_err(|e| e.to_string())?;
                let bytes: Vec<u8> = std::iter::once(0xfeffu16).chain(xml.encode_utf16())
                    .flat_map(u16::to_le_bytes).collect();
                file.write_all(&bytes).map_err(|e| e.to_string())?;
                drop(file);
                run_cli(&schtasks, &["/Create", "/TN", &task, "/XML", &path.to_string_lossy(), "/F"])?;
                Ok(())
            })();
            let _ = fs::remove_file(&path);
            result?;
            Ok(query(&schtasks, &task))
        }
    }
}
