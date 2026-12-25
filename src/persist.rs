use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::AppError;

pub type StrMap = IndexMap<String, String>;
pub type OptStrMap = IndexMap<String, Option<String>>;
pub type NestedMap = IndexMap<String, OptStrMap>;
pub type IntStrMap = IndexMap<usize, String>;

/// 字幕条目：时间轴 + 文本。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SrtEntry {
    pub time: String,
    pub text: String,
}

impl SrtEntry {
    pub fn new(time: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            time: time.into(),
            text: text.into(),
        }
    }
}

pub type SrtMap = IndexMap<usize, SrtEntry>;

fn backup_path(path: &Path) -> PathBuf {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
    if ext.is_empty() {
        parent.join(format!("{stem}_bak"))
    } else {
        parent.join(format!("{stem}_bak.{ext}"))
    }
}

fn io_load_error(path: &Path) -> AppError {
    let bak = backup_path(path);
    AppError::file_load(format!(
        "\r\n以下文件中的一个或多个被拒绝访问，请确保文件未被占用：\r\n[{}]\r\n[{}]\r\n",
        bak.display(),
        path.display()
    ))
}

fn io_save_error(path: &Path) -> AppError {
    let bak = backup_path(path);
    AppError::file_save(format!(
        "\r\n以下文件中的一个或多个被拒绝访问，请确保文件未被占用：\r\n[{}]\r\n[{}]\r\n",
        bak.display(),
        path.display()
    ))
}

/// 读取文件，若存在上次未完成写入留下的 _bak 文件则优先恢复。
fn strip_bom(content: String) -> String {
    content
        .strip_prefix('\u{feff}')
        .map(str::to_string)
        .unwrap_or(content)
}

fn read_with_backup(path: &Path) -> Result<String, AppError> {
    let bak = backup_path(path);
    if bak.exists() {
        match fs::read_to_string(&bak) {
            Ok(content) => {
                let content = strip_bom(content);
                let _ = fs::write(path, &content);
                let _ = fs::remove_file(&bak);
                return Ok(content);
            }
            Err(_) => {
                let _ = fs::remove_file(&bak);
            }
        }
    }
    fs::read_to_string(path)
        .map(strip_bom)
        .map_err(|_| io_load_error(path))
}

/// 先写 _bak，再覆盖正式文件，保证写入过程可恢复。
fn write_with_backup(path: &Path, content: &str) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| io_save_error(path))?;
    }
    let bak = backup_path(path);
    fs::write(&bak, content).map_err(|_| io_save_error(path))?;
    match fs::copy(&bak, path) {
        Ok(_) => {
            let _ = fs::remove_file(&bak);
            Ok(())
        }
        Err(_) => Err(io_save_error(path)),
    }
}

pub fn load_json<T: DeserializeOwned>(path: &Path) -> Result<T, AppError> {
    let content = read_with_backup(path)?;
    serde_json::from_str::<T>(&content).map_err(|err| {
        AppError::file_load(format!(
            "读取Json文件失败:{}",
            err.to_string().lines().last().unwrap_or("未知错误")
        ))
    })
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<(), AppError> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|err| AppError::file_save(format!("序列化Json失败:{err}")))?;
    write_with_backup(path, &json)
}

pub fn save_json_compact<T: Serialize>(path: &Path, value: &T) -> Result<(), AppError> {
    let json = serde_json::to_string(value)
        .map_err(|err| AppError::file_save(format!("序列化Json失败:{err}")))?;
    write_with_backup(path, &json)
}

/// 尝试按 UTF-8 / Shift-JIS / GBK / Big5 顺序严格解码文本文件。
pub fn decode_text(bytes: &[u8]) -> Result<String, AppError> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Some(text) = encoding_rs::UTF_8.decode_without_bom_handling_and_without_replacement(bytes) {
        return Ok(text.into_owned());
    }
    for encoding in [encoding_rs::SHIFT_JIS, encoding_rs::GBK, encoding_rs::BIG5] {
        if let Some(text) = encoding.decode_without_bom_handling_and_without_replacement(bytes) {
            return Ok(text.into_owned());
        }
    }
    Err(AppError::file_load(
        "解码失败，目前仅支持以下编码:UTF8/shift_jis/gbk/big5",
    ))
}

// ===== 文本 (TXT) =====

pub fn load_txt(path: &Path) -> Result<Vec<String>, AppError> {
    let bytes = fs::read(path).map_err(|_| io_load_error(path))?;
    let content = decode_text(&bytes).map_err(|err| AppError::file_load(format!("{}:{}", err, path.display())))?;
    Ok(content
        .replace("\r\n", "\n")
        .split('\n')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

pub fn save_txt(path: &Path, lines: &[String]) -> Result<(), AppError> {
    write_with_backup(path, &lines.join("\n"))
}

// ===== 字幕 (SRT) =====

pub fn load_srt(path: &Path) -> Result<SrtMap, AppError> {
    let content = read_with_backup(path)?;
    parse_srt(&content).map_err(|msg| AppError::file_load(format!("Srt文件格式错误:{msg}")))
}

pub fn parse_srt(content: &str) -> Result<SrtMap, String> {
    let normalized = content.replace("\r\n", "\n");
    let mut map = SrtMap::new();
    for block in normalized.split("\n\n") {
        if block.trim().is_empty() {
            continue;
        }
        let lines: Vec<&str> = block.split('\n').filter(|s| !s.trim().is_empty()).collect();
        if lines.len() < 2 {
            return Err("格式错误！".to_string());
        }
        let index: usize = lines[0].trim().parse().map_err(|_| "格式错误！".to_string())?;
        let time = lines[1].trim().to_string();
        let text = lines[2..].join("\n");
        map.insert(index, SrtEntry { time, text });
    }
    Ok(map)
}

pub fn save_srt(path: &Path, entries: &SrtMap) -> Result<(), AppError> {
    let mut out = String::new();
    for (key, entry) in entries {
        out.push_str(&format!("{key}\n{}\n{}\n\n", entry.time, entry.text));
    }
    write_with_backup(path, &out)
}

// ===== CSV (Translator++) =====

pub fn load_csv_map(path: &Path) -> Result<OptStrMap, AppError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_path(path)
        .map_err(|_| io_load_error(path))?;
    let mut map = OptStrMap::new();
    for record in reader.records() {
        let record = record.map_err(|err| AppError::file_load(format!("读取Csv文件失败:{err}")))?;
        let key = record.get(0).unwrap_or("").to_string();
        let value = match record.get(1) {
            Some(v) if !v.is_empty() => Some(v.to_string()),
            _ => None,
        };
        map.insert(key, value);
    }
    Ok(map)
}

pub fn save_csv_map(path: &Path, map: &OptStrMap) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| io_save_error(path))?;
    }
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_path(path)
        .map_err(|_| io_save_error(path))?;
    for (key, value) in map {
        writer
            .write_record([key.as_str(), value.as_deref().unwrap_or("")])
            .map_err(|_| io_save_error(path))?;
    }
    writer.flush().map_err(|_| io_save_error(path))?;
    Ok(())
}

fn collect_csv_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), AppError> {
    let entries = fs::read_dir(dir).map_err(|_| io_load_error(dir))?;
    for entry in entries {
        let entry = entry.map_err(|_| io_load_error(dir))?;
        let path = entry.path();
        if path.is_dir() {
            collect_csv_files(&path, out)?;
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// 加载文件夹下所有 csv，返回 相对路径 -> (原文 -> 译文) 的嵌套字典。
pub fn load_csv_folder(folder: &Path) -> Result<NestedMap, AppError> {
    let mut files = Vec::new();
    if folder.exists() {
        collect_csv_files(folder, &mut files)?;
    }
    files.sort();
    let mut nested = NestedMap::new();
    for file in files {
        let rel = file
            .strip_prefix(folder)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let map = load_csv_map(&file)?;
        let filtered: OptStrMap = map.into_iter().filter(|(k, _)| !k.trim().is_empty()).collect();
        if !filtered.is_empty() {
            nested.insert(rel, filtered);
        }
    }
    Ok(nested)
}

pub fn save_csv_folder(folder: &Path, nested: &NestedMap) -> Result<(), AppError> {
    fs::create_dir_all(folder).map_err(|_| io_save_error(folder))?;
    for (rel, map) in nested {
        let path = folder.join(rel);
        save_csv_map(&path, map)?;
    }
    Ok(())
}

/// 嵌套字典拍平为 "相对路径||原文" -> 译文。
pub fn to_merge_dic(nested: &NestedMap) -> OptStrMap {
    let mut result = OptStrMap::new();
    for (file, map) in nested {
        for (text, value) in map {
            result.insert(format!("{file}||{text}"), value.clone());
        }
    }
    result
}

/// 拍平字典还原为嵌套字典。
pub fn to_separate_dic(merge: &OptStrMap) -> NestedMap {
    let mut nested = NestedMap::new();
    for (key, value) in merge {
        let (file, text) = match key.split_once("||") {
            Some((f, t)) => (f.to_string(), t.to_string()),
            None => (key.clone(), String::new()),
        };
        nested
            .entry(file)
            .or_default()
            .insert(text, value.clone());
    }
    nested
}

pub fn total_count(nested: &NestedMap) -> usize {
    nested.values().map(|m| m.len()).sum()
}

// ===== 换行符位置计算与还原（移植自 LineBreakOperator） =====

/// 去除待翻译文本中的换行/制表符，并记录它们在原字符串中的相对位置。
pub fn calculate_newline_positions(
    text: &str,
    escape_chars: &[&str],
) -> (IndexMap<String, Vec<f64>>, String) {
    let mut result = IndexMap::new();
    let mut current = text.to_string();
    for escape in escape_chars {
        let mut positions = Vec::new();
        let length = current.chars().count();
        if length > 0 {
            let parts: Vec<&str> = current.split(escape).collect();
            let mut current_length = 0usize;
            for part in parts.iter().take(parts.len().saturating_sub(1)) {
                current_length += part.chars().count();
                positions.push(current_length as f64 / length as f64);
            }
        }
        result.insert((*escape).to_string(), positions);
        current = current.replace(escape, "");
    }
    (result, current)
}

const PUNCTUATION_AFTER: &str = "・．，。！？；：”’）】》,!?;:\"')]}>…♡~#$%^&*@";
const PUNCTUATION_BEFORE: &str = "“‘（【《([{<";

/// 根据记录的位置把换行符插回译文。
pub fn insert_newlines(translated: &str, positions: &IndexMap<String, Vec<f64>>) -> String {
    let mut text: Vec<char> = translated.chars().collect();
    let after: Vec<char> = PUNCTUATION_AFTER.chars().collect();
    let before: Vec<char> = PUNCTUATION_BEFORE.chars().collect();

    for (escape, pos_list) in positions.iter().rev() {
        let length = text.len();
        if length == 0 || pos_list.is_empty() {
            continue;
        }
        let average = length as f64 / (pos_list.len() + 1) as f64;
        let mut result: Vec<char> = Vec::with_capacity(length + pos_list.len() * escape.chars().count());
        let mut last_pos = 0usize;

        for &pos in pos_list {
            let mut current = ((pos * length as f64) as usize).min(length).max(last_pos);
            if average >= 4.0 {
                let mut punctuation_pos: Option<usize> = None;
                let scan_end = (current + 3).min(length);
                for i in current..scan_end {
                    if after.contains(&text[i]) {
                        punctuation_pos = Some(i + 1);
                        break;
                    } else if before.contains(&text[i]) {
                        punctuation_pos = Some(i);
                        break;
                    }
                }
                if punctuation_pos.is_none() {
                    let mut i = current as isize - 1;
                    let lower = (current as isize - 4).max(-1);
                    while i > lower {
                        let idx = i as usize;
                        if after.contains(&text[idx]) {
                            punctuation_pos = Some(idx + 1);
                            break;
                        } else if before.contains(&text[idx]) {
                            punctuation_pos = Some(idx);
                            break;
                        }
                        i -= 1;
                    }
                }
                if let Some(p) = punctuation_pos {
                    current = p.min(length).max(last_pos);
                }
            }

            result.extend_from_slice(&text[last_pos..current]);
            result.extend(escape.chars());
            last_pos = current;
        }
        result.extend_from_slice(&text[last_pos..]);
        text = result;
    }

    text.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_roundtrip_keeps_count() {
        let (positions, plain) = calculate_newline_positions("第一行\n第二行\n第三行", &["\r\n", "\n", "\t"]);
        assert_eq!(plain, "第一行第二行第三行");
        let restored = insert_newlines(&plain, &positions);
        assert_eq!(restored.matches('\n').count(), 2);
        assert_eq!(restored.replace('\n', ""), plain);
    }

    #[test]
    fn newline_insert_prefers_punctuation() {
        let (positions, _) = calculate_newline_positions("Hello world.\nNext line.", &["\r\n", "\n", "\t"]);
        let restored = insert_newlines("你好世界。下一行。", &positions);
        assert!(restored.contains('\n'));
        assert!(restored.starts_with("你好世界。"));
    }

    #[test]
    fn srt_parse_and_format() {
        let content = "1\n00:00:01,000 --> 00:00:02,000\n你好\n世界\n\n2\n00:00:03,000 --> 00:00:04,000\n再见\n\n";
        let map = parse_srt(content).unwrap();
        assert_eq!(map.len(), 2);
        assert_eq!(map[&1].time, "00:00:01,000 --> 00:00:02,000");
        assert_eq!(map[&1].text, "你好\n世界");
        assert_eq!(map[&2].text, "再见");
    }

    #[test]
    fn merge_and_separate_tpp() {
        let mut inner = OptStrMap::new();
        inner.insert("原文".to_string(), Some("译文".to_string()));
        let mut nested = NestedMap::new();
        nested.insert("sub/a.csv".to_string(), inner);
        let merged = to_merge_dic(&nested);
        assert!(merged.contains_key("sub/a.csv||原文"));
        let back = to_separate_dic(&merged);
        assert_eq!(back["sub/a.csv"]["原文"], Some("译文".to_string()));
    }
}
