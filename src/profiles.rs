use crate::{config::normalized_path, win::{equal, mvolt_cli}};
use serde::Deserialize;
use serde_json::Value;
use std::{env, fs, io::ErrorKind, path::{Path, PathBuf}};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub exe: String,
    pub gpu_id: String,
}

impl Request {
    pub fn new(exe: &str, gpu_id: &str) -> Result<Self, String> {
        let exe = normalized_path(exe.trim().trim_matches('"'));
        let path = Path::new(&exe);
        if !path.is_absolute() || !path.is_file()
            || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err("请选择 mVolt+.exe 后自动读取 Profile".into());
        }
        let gpu_id = gpu_id.trim().to_owned();
        if gpu_id.contains('\0') || gpu_id.starts_with('-') {
            return Err("GPU ID 无效".into());
        }
        Ok(Self { exe, gpu_id })
    }
}

#[derive(Clone)]
pub struct Source {
    pub request: Request,
    pub path: PathBuf,
    pub vbios: String,
}

#[derive(Deserialize)]
struct Device {
    vbios: String,
    adapter_id: String,
}

impl Device {
    fn filename(&self) -> Result<String, String> {
        // mVolt+ documents one file per VBIOS and stable adapter identity.
        // Never fall back to an unrelated adapter or migration backup.
        let valid = |s: &str| !s.is_empty() && s.bytes().all(|c|
            c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'));
        if !valid(&self.vbios) || !valid(&self.adapter_id)
            || matches!(self.vbios.as_str(), "." | "..")
            || matches!(self.adapter_id.as_str(), "." | "..")
        {
            return Err("mVolt+ 返回的 GPU 标识或 VBIOS 无效".into());
        }
        Ok(format!("{}-{}.json", self.vbios, self.adapter_id))
    }
}

fn directory(exe: &Path) -> Result<PathBuf, String> {
    let folder = exe.parent().ok_or("无法定位 mVolt+ 程序目录")?;
    if folder.join("portable.txt").is_file() {
        Ok(folder.join("Data").join("profiles"))
    } else {
        let local = env::var_os("LOCALAPPDATA").ok_or("无法获取 LOCALAPPDATA")?;
        Ok(PathBuf::from(local).join("mVolt+").join("profiles"))
    }
}

pub fn discover(request: Request) -> Result<Source, String> {
    let exe = Path::new(&request.exe);
    let output = mvolt_cli(exe, &request.gpu_id, &["--status"])?;
    let output = std::str::from_utf8(&output).map_err(|e| format!("mVolt+ 状态编码无效：{e}"))?;
    let device: Device = serde_json::from_str(output.trim_start_matches('\u{feff}').trim())
        .map_err(|e| format!("无法识别当前 GPU 与 VBIOS：{e}"))?;
    if !request.gpu_id.is_empty() && !equal(&device.adapter_id, &request.gpu_id) {
        return Err("mVolt+ 返回的 GPU 与所选 GPU ID 不一致".into());
    }
    let path = directory(exe)?.join(device.filename()?);
    Ok(Source { request, path, vbios: device.vbios })
}

impl Source {
    pub fn names(&self) -> Result<Vec<String>, String> {
        let data = match fs::read(&self.path) {
            Ok(data) => data,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(format!("当前 GPU / VBIOS {} 未找到 Profile 文件，请先在 mVolt+ 中保存", self.vbios));
            }
            Err(e) => return Err(format!("Profile 文件读取失败：{e}")),
        };
        parse_names(&data)
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object()?.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

fn name(entry: &Value) -> Option<&str> {
    field(entry, "name").or_else(|| field(entry, "profile_name"))?.as_str()
}

fn parse_names(bytes: &[u8]) -> Result<Vec<String>, String> {
    let root: Value = serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
        .map_err(|e| format!("Profile JSON 解析失败：{e}"))?;
    let collection = if let Some(profiles) = field(&root, "profiles").or_else(|| field(&root, "saved_profiles")) {
        profiles
    } else if root.is_array() {
        &root
    } else {
        // Accommodate older envelopes with another collection key only when
        // a single array unambiguously consists of named profile records.
        let mut candidates = root.as_object().into_iter().flat_map(|object| object.values())
            .filter(|value| value.as_array().is_some_and(|entries| !entries.is_empty() &&
                entries.iter().all(|entry| name(entry).is_some() && field(entry, "id").is_some())));
        let collection = candidates.next().ok_or("无法识别 mVolt+ Profile 文件结构")?;
        if candidates.next().is_some() {
            return Err("Profile 文件包含多个可能的配置列表".into());
        }
        collection
    };

    let entries: Vec<&Value> = if let Some(entries) = collection.as_array() {
        entries.iter().collect()
    } else if let Some(entries) = collection.as_object() {
        entries.values().collect()
    } else {
        return Err("Profile 列表格式无效".into());
    };

    let mut names: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = name(entry).ok_or("Profile 条目缺少名称")?;
        if name.trim().is_empty() || name.contains('\0') || name.starts_with('-') {
            // The existing CLI binding cannot represent these names safely.
            continue;
        }
        if !names.iter().any(|existing| equal(existing, name)) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_saved_profile_names() {
        let json = br#"{"preferences":{"name":"Other"},"profiles":[{"id":"a","name":"BF6","settings":{"name":"Do not list"}},{"id":"b","name":"MHWilds"},{"id":"c","name":"Default"}]}"#;
        assert_eq!(parse_names(json).unwrap(), ["BF6", "MHWilds", "Default"]);
    }

    #[test]
    fn accepts_empty_and_bom_prefixed_catalogs() {
        assert!(parse_names(br#"{"profiles":[]}"#).unwrap().is_empty());
        let data = [b"\xef\xbb\xbf".as_slice(), br#"[{"name":"Daily"}]"#.as_slice()].concat();
        assert_eq!(parse_names(&data).unwrap(), ["Daily"]);
    }

    #[test]
    fn supports_keyed_profiles_and_preserves_unicode() {
        let json = "{\"saved_profiles\":{\"a\":{\"name\":\"日常\"},\"b\":{\"name\":\"BF6\"}}}";
        let names = parse_names(json.as_bytes()).unwrap();
        assert_eq!(names, ["日常", "BF6"]);
    }

    #[test]
    fn rejects_unknown_or_malformed_catalog() {
        assert!(parse_names(br#"{"preferences":{"name":"Other"}}"#).is_err());
        assert!(parse_names(br#"{"profiles":[{"id":"a"}]}"#).is_err());
        assert!(parse_names(b"{").is_err());
    }

    #[test]
    fn uses_exact_device_filename() {
        let device = Device { vbios: "95.06.35.00.0f".into(), adapter_id: "pci-282010de-13991d05-00002820-b01-s00".into() };
        assert_eq!(device.filename().unwrap(), "95.06.35.00.0f-pci-282010de-13991d05-00002820-b01-s00.json");
        let invalid = Device { vbios: "../other".into(), adapter_id: "pci-123".into() };
        assert!(invalid.filename().is_err());
    }
}
