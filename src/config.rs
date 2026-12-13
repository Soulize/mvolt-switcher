use crate::win::{equal, wide};
use serde::{Deserialize, Serialize};
use std::{env, fs, io::Write, path::{Path, PathBuf}};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub mvolt: String,
    pub default_profile: String,
    pub rules: Vec<Rule>,
    pub enabled: bool,
    pub gpu_id: String,
}

impl Default for Config {
    fn default() -> Self {
        Self { mvolt: String::new(), default_profile: String::new(),
            rules: Vec::new(), enabled: true, gpu_id: String::new() }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Rule {
    pub exe: String,
    pub profile: String,
}

impl Rule {
    pub fn filename(&self) -> &str {
        self.exe.rsplit(['\\', '/']).next().unwrap_or(&self.exe)
    }
    pub fn is_path(&self) -> bool { self.exe.contains(['\\', '/']) }
}

pub fn file() -> Result<PathBuf, String> {
    let root = env::var_os("LOCALAPPDATA").ok_or("无法获取 LOCALAPPDATA")?;
    Ok(PathBuf::from(root).join("mVoltProfileSwitcher").join("config.json"))
}

pub fn load() -> Result<Config, String> {
    match fs::read(file()?) {
        Ok(data) => serde_json::from_slice(&data).map_err(|e| format!("配置读取失败：{e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut config = Config::default();
            if let Ok(exe) = env::current_exe() {
                let candidate = exe.with_file_name("mVolt+.exe");
                if candidate.is_file() {
                    config.mvolt = candidate.to_string_lossy().into_owned();
                }
            }
            Ok(config)
        }
        Err(e) => Err(format!("配置读取失败：{e}")),
    }
}

pub fn save(config: &Config) -> Result<(), String> {
    let path = file()?;
    let tmp = path.with_extension("tmp");
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        fs::create_dir_all(path.parent().unwrap())?;
        let data = serde_json::to_vec_pretty(config)?;
        let mut output = fs::File::create(&tmp)?;
        output.write_all(&data)?;
        output.sync_all()?;
        drop(output);
        if unsafe { MoveFileExW(wide(&tmp).as_ptr(), wide(&path).as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result.map_err(|e| format!("配置保存失败：{e}"))
}

pub fn normalized_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
    }
}

fn clean_profile(value: &mut String) -> Result<(), String> {
    *value = value.trim().to_owned();
    if value.is_empty() || value.contains('\0') || value.starts_with('-') {
        return Err("请输入有效的 mVolt+ Profile 名称".into());
    }
    Ok(())
}

pub fn validate_rule(rule: &mut Rule) -> Result<(), String> {
    rule.exe = normalized_path(rule.exe.trim().trim_matches('"'));
    if rule.exe.contains('\0') || !rule.filename().to_ascii_lowercase().ends_with(".exe") || rule.filename().len() <= 4 {
        return Err("请选择 EXE 文件或输入完整的 EXE 文件名".into());
    }
    if rule.is_path() {
        let path = Path::new(&rule.exe);
        if !path.is_absolute() { return Err("应用路径必须是绝对路径".into()); }
        if let Ok(resolved) = fs::canonicalize(path) {
            rule.exe = normalized_path(&resolved.to_string_lossy());
        }
    } else if rule.exe.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Err("EXE 文件名含无效字符".into());
    }
    clean_profile(&mut rule.profile)
}

pub fn validate(config: &mut Config) -> Result<(), String> {
    config.mvolt = normalized_path(config.mvolt.trim().trim_matches('"'));
    let path = Path::new(&config.mvolt);
    if !path.is_absolute() || !path.is_file() || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Err("请选择有效的 mVolt+.exe 绝对路径".into());
    }
    config.gpu_id = config.gpu_id.trim().to_owned();
    if config.gpu_id.contains('\0') || config.gpu_id.starts_with('-') {
        return Err("GPU ID 无效".into());
    }
    clean_profile(&mut config.default_profile)?;
    for index in 0..config.rules.len() {
        validate_rule(&mut config.rules[index])?;
        if config.rules[..index].iter().any(|r| equal(&r.exe, &config.rules[index].exe)) {
            return Err(format!("重复的 EXE 绑定：{}", config.rules[index].exe));
        }
    }
    Ok(())
}
