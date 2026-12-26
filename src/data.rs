use std::path::Path;

use crate::error::AppError;
use crate::model::{GenerateFileType, TranslateType};
use crate::paths::AppPaths;
use crate::persist::{
    IntStrMap, NestedMap, OptStrMap, SrtEntry, SrtMap, StrMap, load_csv_folder, load_json, load_srt,
    load_txt, save_csv_folder, save_json, save_srt, save_txt, to_merge_dic, to_separate_dic,
    total_count,
};
use crate::rules::{CleanRule, normalize_nfkc};

#[derive(Debug, Clone)]
pub struct KvData {
    pub source: StrMap,
    pub cleaned: Option<StrMap>,
    pub successful: StrMap,
    pub failed: StrMap,
    pub not_translated: StrMap,
}

#[derive(Debug, Clone)]
pub struct TppData {
    pub source: OptStrMap,
    pub cleaned: Option<OptStrMap>,
    pub successful: OptStrMap,
    pub failed: OptStrMap,
    pub not_translated: OptStrMap,
}

#[derive(Debug, Clone)]
pub struct SrtData {
    pub source: SrtMap,
    pub cleaned: Option<SrtMap>,
    pub successful: SrtMap,
    pub failed: SrtMap,
    pub not_translated: SrtMap,
}

#[derive(Debug, Clone)]
pub struct TxtData {
    pub source: Vec<String>,
    pub cleaned: Option<Vec<String>>,
    pub successful: IntStrMap,
    pub failed: IntStrMap,
    pub not_translated: IntStrMap,
}

#[derive(Debug, Clone)]
pub enum TranslateData {
    Kv(KvData),
    Tpp(TppData),
    Srt(SrtData),
    Txt(TxtData),
}

impl TranslateData {
    pub fn load(
        paths: &AppPaths,
        dic_name: &str,
        file_name: &str,
        ty: TranslateType,
    ) -> Result<Self, AppError> {
        match ty {
            TranslateType::Kv => Ok(Self::Kv(KvData::load(paths, dic_name)?)),
            TranslateType::Tpp => Ok(Self::Tpp(TppData::load(paths, dic_name, file_name)?)),
            TranslateType::Srt => Ok(Self::Srt(SrtData::load(paths, dic_name)?)),
            TranslateType::Txt => Ok(Self::Txt(TxtData::load(paths, dic_name)?)),
            TranslateType::Unknow => Err(AppError::known("不支持的翻译文件类型")),
        }
    }

    pub fn empty(ty: TranslateType) -> Self {
        match ty {
            TranslateType::Kv => Self::Kv(KvData {
                source: StrMap::new(),
                cleaned: None,
                successful: StrMap::new(),
                failed: StrMap::new(),
                not_translated: StrMap::new(),
            }),
            TranslateType::Tpp => Self::Tpp(TppData {
                source: OptStrMap::new(),
                cleaned: None,
                successful: OptStrMap::new(),
                failed: OptStrMap::new(),
                not_translated: OptStrMap::new(),
            }),
            TranslateType::Srt => Self::Srt(SrtData {
                source: SrtMap::new(),
                cleaned: None,
                successful: SrtMap::new(),
                failed: SrtMap::new(),
                not_translated: SrtMap::new(),
            }),
            TranslateType::Txt | TranslateType::Unknow => Self::Txt(TxtData {
                source: Vec::new(),
                cleaned: None,
                successful: IntStrMap::new(),
                failed: IntStrMap::new(),
                not_translated: IntStrMap::new(),
            }),
        }
    }

    pub fn ty(&self) -> TranslateType {
        match self {
            Self::Kv(_) => TranslateType::Kv,
            Self::Tpp(_) => TranslateType::Tpp,
            Self::Srt(_) => TranslateType::Srt,
            Self::Txt(_) => TranslateType::Txt,
        }
    }

    pub fn is_cleaned(&self) -> bool {
        match self {
            Self::Kv(d) => d.cleaned.is_some(),
            Self::Tpp(d) => d.cleaned.is_some(),
            Self::Srt(d) => d.cleaned.is_some(),
            Self::Txt(d) => d.cleaned.is_some(),
        }
    }

    pub fn failed_count(&self) -> usize {
        match self {
            Self::Kv(d) => d.failed.len(),
            Self::Tpp(d) => d.failed.len(),
            Self::Srt(d) => d.failed.len(),
            Self::Txt(d) => d.failed.len(),
        }
    }

    pub fn successful_count(&self) -> usize {
        match self {
            Self::Kv(d) => d.successful.len(),
            Self::Tpp(d) => d.successful.len(),
            Self::Srt(d) => d.successful.len(),
            Self::Txt(d) => d.successful.len(),
        }
    }

    /// 清理后的总条目数（用于并发进度日志）。
    pub fn total_count(&self) -> usize {
        match self {
            Self::Kv(d) => d.cleaned.as_ref().map(|m| m.len()).unwrap_or(0),
            Self::Tpp(d) => d.cleaned.as_ref().map(|m| m.len()).unwrap_or(0),
            Self::Srt(d) => d.cleaned.as_ref().map(|m| m.len()).unwrap_or(0),
            Self::Txt(d) => d.cleaned.as_ref().map(|m| m.len()).unwrap_or(0),
        }
    }

    pub fn get_progress(&self) -> f64 {
        let (cleaned_len, done) = match self {
            Self::Kv(d) => (d.cleaned.as_ref().map(|m| m.len()), d.successful.len() + d.failed.len()),
            Self::Tpp(d) => (d.cleaned.as_ref().map(|m| m.len()), d.successful.len() + d.failed.len()),
            Self::Srt(d) => (d.cleaned.as_ref().map(|m| m.len()), d.successful.len() + d.failed.len()),
            Self::Txt(d) => (d.cleaned.as_ref().map(|m| m.len()), d.successful.len() + d.failed.len()),
        };
        match cleaned_len {
            None => 0.0,
            Some(0) => 100.0,
            Some(total) => done as f64 / total as f64 * 100.0,
        }
    }

    pub fn get_untranslated(&mut self) {
        match self {
            Self::Kv(d) => {
                d.not_translated.clear();
                if let Some(cleaned) = &d.cleaned {
                    for (k, v) in cleaned {
                        if d.successful.contains_key(k) || d.failed.contains_key(k) {
                            continue;
                        }
                        d.not_translated.insert(k.clone(), v.clone());
                    }
                }
            }
            Self::Tpp(d) => {
                d.not_translated.clear();
                if let Some(cleaned) = &d.cleaned {
                    for (k, v) in cleaned {
                        if d.successful.contains_key(k) || d.failed.contains_key(k) {
                            continue;
                        }
                        d.not_translated.insert(k.clone(), v.clone());
                    }
                }
            }
            Self::Srt(d) => {
                d.not_translated.clear();
                if let Some(cleaned) = &d.cleaned {
                    for (k, v) in cleaned {
                        if d.successful.contains_key(k) || d.failed.contains_key(k) {
                            continue;
                        }
                        d.not_translated.insert(*k, v.clone());
                    }
                }
            }
            Self::Txt(d) => {
                d.not_translated.clear();
                if let Some(cleaned) = &d.cleaned {
                    for (i, text) in cleaned.iter().enumerate() {
                        if d.successful.contains_key(&i) || d.failed.contains_key(&i) {
                            continue;
                        }
                        d.not_translated.insert(i, text.clone());
                    }
                }
            }
        }
    }

    pub fn clear_failed(&mut self) {
        match self {
            Self::Kv(d) => d.failed.clear(),
            Self::Tpp(d) => d.failed.clear(),
            Self::Srt(d) => d.failed.clear(),
            Self::Txt(d) => d.failed.clear(),
        }
    }

    pub fn save_successful(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        match self {
            Self::Kv(d) => d.save_successful(paths, dic_name),
            Self::Tpp(d) => d.save_successful(paths, dic_name),
            Self::Srt(d) => d.save_successful(paths, dic_name),
            Self::Txt(d) => d.save_successful(paths, dic_name),
        }
    }

    pub fn save_failed(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        match self {
            Self::Kv(d) => save_json(
                &paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Failed),
                &d.failed,
            ),
            Self::Tpp(d) => save_json(
                &paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Failed),
                &to_separate_dic(&d.failed),
            ),
            Self::Srt(d) => save_srt(
                &paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Failed),
                &d.failed,
            ),
            Self::Txt(d) => save_json(
                &paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Failed),
                &d.failed,
            ),
        }
    }
}

impl KvData {
    pub fn load(paths: &AppPaths, dic_name: &str) -> Result<Self, AppError> {
        let source_file = paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Source);
        if !source_file.exists() {
            return Err(AppError::known("不存在原始文件！"));
        }
        let source: StrMap = load_json(&source_file)?;
        let cleaned_file = paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Cleaned);
        let cleaned: Option<StrMap> = if cleaned_file.exists() {
            Some(load_json(&cleaned_file)?)
        } else {
            None
        };
        let successful_file = paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Successful);
        let successful: StrMap = if successful_file.exists() {
            load_json(&successful_file)?
        } else {
            StrMap::new()
        };
        let failed_file = paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Failed);
        let failed: StrMap = if failed_file.exists() {
            load_json(&failed_file)?
        } else {
            StrMap::new()
        };
        Ok(Self {
            source,
            cleaned,
            successful,
            failed,
            not_translated: StrMap::new(),
        })
    }

    pub fn clean(
        paths: &AppPaths,
        dic_name: &str,
        rule: &CleanRule,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), AppError> {
        let source_file = paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Source);
        if !source_file.exists() {
            return Err(AppError::known("不存在原始数据文件！"));
        }
        let source: StrMap = load_json(&source_file)?;
        let keys: Vec<String> = source.keys().cloned().collect();
        let kept = rule.keep(&keys);
        let keep_set: std::collections::HashSet<&str> = kept.iter().map(String::as_str).collect();
        let mut output = StrMap::new();
        for (key, value) in &source {
            if cancel() {
                return Err(AppError::Cancelled("清理任务被终止".to_string()));
            }
            if keep_set.contains(key.as_str()) {
                output.insert(key.clone(), normalize_nfkc(value));
            }
        }
        save_json(
            &paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Cleaned),
            &output,
        )
    }

    pub fn save_successful(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_json(
            &paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Successful),
            &self.successful,
        )
    }

    pub fn save_failed(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_json(
            &paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Failed),
            &self.failed,
        )
    }

    pub fn merge(&self, paths: &AppPaths, dic_name: &str, file_name: &str) -> Result<(), AppError> {
        let data = Self::load(paths, dic_name)?;
        let mut merged = StrMap::new();
        for key in data.source.keys() {
            if let Some(v) = data.successful.get(key) {
                merged.insert(key.clone(), v.clone());
            } else if let Some(v) = data.failed.get(key) {
                merged.insert(key.clone(), v.clone());
            }
        }
        save_json(&paths.merged_file(dic_name, file_name), &merged)
    }
}

impl TppData {
    pub fn load(paths: &AppPaths, dic_name: &str, _file_name: &str) -> Result<Self, AppError> {
        let source_dir = paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Source);
        if !source_dir.is_dir() {
            return Err(AppError::known("不存在原始文件！"));
        }
        let nested = load_csv_folder(&source_dir)?;
        let source = to_merge_dic(&nested);
        let cleaned_file = paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Cleaned);
        let cleaned: Option<OptStrMap> = if cleaned_file.exists() {
            let nested: NestedMap = load_json(&cleaned_file)?;
            Some(to_merge_dic(&nested))
        } else {
            None
        };
        let successful_file = paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Successful);
        let successful: OptStrMap = if successful_file.exists() {
            let nested: NestedMap = load_json(&successful_file)?;
            to_merge_dic(&nested)
        } else {
            OptStrMap::new()
        };
        let failed_file = paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Failed);
        let failed: OptStrMap = if failed_file.exists() {
            let nested: NestedMap = load_json(&failed_file)?;
            to_merge_dic(&nested)
        } else {
            OptStrMap::new()
        };
        Ok(Self {
            source,
            cleaned,
            successful,
            failed,
            not_translated: OptStrMap::new(),
        })
    }

    pub fn clean(
        paths: &AppPaths,
        dic_name: &str,
        rule: &CleanRule,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), AppError> {
        let source_dir = paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Source);
        if !source_dir.is_dir() {
            return Err(AppError::known("不存在原始数据文件！"));
        }
        let nested = load_csv_folder(&source_dir)?;
        let keys: Vec<String> = nested
            .values()
            .flat_map(|m| m.keys().cloned())
            .collect();
        let kept = rule.keep(&keys);
        let keep_set: std::collections::HashSet<&str> = kept.iter().map(String::as_str).collect();
        let mut output = NestedMap::new();
        for (file, map) in &nested {
            for key in map.keys() {
                if cancel() {
                    return Err(AppError::Cancelled("清理任务被终止".to_string()));
                }
                if keep_set.contains(key.as_str()) {
                    output
                        .entry(file.clone())
                        .or_default()
                        .insert(key.clone(), Some(normalize_nfkc(key)));
                }
            }
        }
        save_json(
            &paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Cleaned),
            &output,
        )
    }

    pub fn save_successful(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_json(
            &paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Successful),
            &to_separate_dic(&self.successful),
        )
    }

    pub fn save_failed(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_json(
            &paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Failed),
            &to_separate_dic(&self.failed),
        )
    }

    pub fn merge(&self, paths: &AppPaths, dic_name: &str, file_name: &str) -> Result<(), AppError> {
        let data = Self::load(paths, dic_name, file_name)?;
        let mut merged = OptStrMap::new();
        for key in data.source.keys() {
            if let Some(v) = data.successful.get(key) {
                merged.insert(key.clone(), v.clone());
            } else if let Some(v) = data.failed.get(key) {
                merged.insert(key.clone(), v.clone());
            }
        }
        save_csv_folder(
            &paths.merged_file(dic_name, file_name),
            &to_separate_dic(&merged),
        )
    }
}

impl SrtData {
    pub fn load(paths: &AppPaths, dic_name: &str) -> Result<Self, AppError> {
        let source_file = paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Source);
        if !source_file.exists() {
            return Err(AppError::known("不存在原始文件！"));
        }
        let source = load_srt(&source_file)?;
        let cleaned_file = paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Cleaned);
        let cleaned: Option<SrtMap> = if cleaned_file.exists() {
            Some(load_srt(&cleaned_file)?)
        } else {
            None
        };
        let successful_file = paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Successful);
        let successful: SrtMap = if successful_file.exists() {
            load_srt(&successful_file)?
        } else {
            SrtMap::new()
        };
        let failed_file = paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Failed);
        let failed: SrtMap = if failed_file.exists() {
            load_srt(&failed_file)?
        } else {
            SrtMap::new()
        };
        Ok(Self {
            source,
            cleaned,
            successful,
            failed,
            not_translated: SrtMap::new(),
        })
    }

    pub fn clean(
        paths: &AppPaths,
        dic_name: &str,
        rule: &CleanRule,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), AppError> {
        let source_file = paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Source);
        if !source_file.exists() {
            return Err(AppError::known("不存在原始数据文件！"));
        }
        let source = load_srt(&source_file)?;
        let texts: Vec<String> = source.values().map(|v| v.text.clone()).collect();
        let kept = rule.keep(&texts);
        let keep_set: std::collections::HashSet<&str> = kept.iter().map(String::as_str).collect();
        let mut sorted: Vec<(&usize, &SrtEntry)> = source.iter().collect();
        sorted.sort_by_key(|(k, _)| **k);
        let mut output = SrtMap::new();
        let mut index = 1usize;
        for (_, entry) in sorted {
            if cancel() {
                return Err(AppError::Cancelled("清理任务被终止".to_string()));
            }
            if keep_set.contains(entry.text.as_str()) {
                output.insert(index, entry.clone());
                index += 1;
            }
        }
        save_srt(
            &paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Cleaned),
            &output,
        )
    }

    pub fn save_successful(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_srt(
            &paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Successful),
            &self.successful,
        )
    }

    pub fn save_failed(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_srt(
            &paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Failed),
            &self.failed,
        )
    }

    pub fn merge(&self, paths: &AppPaths, dic_name: &str, file_name: &str) -> Result<(), AppError> {
        let data = Self::load(paths, dic_name)?;
        let mut merged: Vec<(usize, SrtEntry)> = Vec::new();
        for key in data.source.keys() {
            if let Some(v) = data.successful.get(key) {
                merged.push((*key, v.clone()));
            } else if let Some(v) = data.failed.get(key) {
                merged.push((*key, v.clone()));
            }
        }
        merged.sort_by_key(|(k, _)| *k);
        let mut output = SrtMap::new();
        for (i, (_, entry)) in merged.into_iter().enumerate() {
            output.insert(i + 1, entry);
        }
        save_srt(&paths.merged_file(dic_name, file_name), &output)
    }
}

impl TxtData {
    pub fn load(paths: &AppPaths, dic_name: &str) -> Result<Self, AppError> {
        let source_file = paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Source);
        if !source_file.exists() {
            return Err(AppError::known("不存在原始文件！"));
        }
        let source = load_txt(&source_file)?;
        let cleaned_file = paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Cleaned);
        let cleaned: Option<Vec<String>> = if cleaned_file.exists() {
            Some(load_txt(&cleaned_file)?)
        } else {
            None
        };
        let successful_file = paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Successful);
        let successful: IntStrMap = if successful_file.exists() {
            load_json(&successful_file)?
        } else {
            IntStrMap::new()
        };
        let failed_file = paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Failed);
        let failed: IntStrMap = if failed_file.exists() {
            load_json(&failed_file)?
        } else {
            IntStrMap::new()
        };
        Ok(Self {
            source,
            cleaned,
            successful,
            failed,
            not_translated: IntStrMap::new(),
        })
    }

    pub fn clean(
        paths: &AppPaths,
        dic_name: &str,
        rule: &CleanRule,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), AppError> {
        let source_file = paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Source);
        if !source_file.exists() {
            return Err(AppError::known("不存在原始数据文件！"));
        }
        let source = load_txt(&source_file)?;
        if cancel() {
            return Err(AppError::Cancelled("清理任务被终止".to_string()));
        }
        let kept = rule.keep(&source);
        save_txt(
            &paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Cleaned),
            &kept,
        )
    }

    pub fn save_successful(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_json(
            &paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Successful),
            &self.successful,
        )
    }

    pub fn save_failed(&self, paths: &AppPaths, dic_name: &str) -> Result<(), AppError> {
        save_json(
            &paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Failed),
            &self.failed,
        )
    }

    pub fn merge(&self, paths: &AppPaths, dic_name: &str, file_name: &str) -> Result<(), AppError> {
        let data = Self::load(paths, dic_name)?;
        let cleaned = data.cleaned.clone().unwrap_or_default();
        let mut merged = Vec::with_capacity(cleaned.len());
        for i in 0..cleaned.len() {
            if let Some(v) = data.successful.get(&i) {
                merged.push(v.clone());
            } else if let Some(v) = data.failed.get(&i) {
                merged.push(v.clone());
            }
        }
        save_txt(&paths.merged_file(dic_name, file_name), &merged)
    }
}

/// 对应各 TranslateData 的静态 Clear。
pub fn clean_data(
    paths: &AppPaths,
    dic_name: &str,
    ty: TranslateType,
    rule: &CleanRule,
    cancel: &dyn Fn() -> bool,
) -> Result<(), AppError> {
    match ty {
        TranslateType::Kv => KvData::clean(paths, dic_name, rule, cancel),
        TranslateType::Tpp => TppData::clean(paths, dic_name, rule, cancel),
        TranslateType::Srt => SrtData::clean(paths, dic_name, rule, cancel),
        TranslateType::Txt => TxtData::clean(paths, dic_name, rule, cancel),
        TranslateType::Unknow => Err(AppError::known("不支持的翻译文件类型")),
    }
}

/// 对应各 TranslateData.HasFailedData。
pub fn has_failed_data(paths: &AppPaths, dic_name: &str, ty: TranslateType) -> bool {
    let failed_file = paths.data_file(dic_name, ty, GenerateFileType::Failed);
    if !failed_file.exists() {
        return false;
    }
    match ty {
        TranslateType::Kv => load_json::<StrMap>(&failed_file).map(|m| !m.is_empty()).unwrap_or(false),
        TranslateType::Tpp => load_json::<NestedMap>(&failed_file)
            .map(|m| total_count(&m) != 0)
            .unwrap_or(false),
        TranslateType::Srt => load_srt(&failed_file).map(|m| !m.is_empty()).unwrap_or(false),
        TranslateType::Txt => load_json::<IntStrMap>(&failed_file)
            .map(|m| !m.is_empty())
            .unwrap_or(false),
        TranslateType::Unknow => false,
    }
}

/// 将任务原始数据保存为内部存储结构。
pub fn save_source_from_input(
    paths: &AppPaths,
    dic_name: &str,
    ty: TranslateType,
    input: &InputSource,
) -> Result<(), AppError> {
    match (ty, input) {
        (TranslateType::Kv, InputSource::Kv(map)) => save_json(
            &paths.data_file(dic_name, TranslateType::Kv, GenerateFileType::Source),
            map,
        ),
        (TranslateType::Tpp, InputSource::Tpp(nested)) => save_csv_folder(
            &paths.data_file(dic_name, TranslateType::Tpp, GenerateFileType::Source),
            nested,
        ),
        (TranslateType::Srt, InputSource::Srt(map)) => save_srt(
            &paths.data_file(dic_name, TranslateType::Srt, GenerateFileType::Source),
            map,
        ),
        (TranslateType::Txt, InputSource::Txt(list)) => save_txt(
            &paths.data_file(dic_name, TranslateType::Txt, GenerateFileType::Source),
            list,
        ),
        _ => Err(AppError::known("不支持的翻译文件类型")),
    }
}

/// 外部导入的原始数据。
pub enum InputSource {
    Kv(StrMap),
    Tpp(NestedMap),
    Srt(SrtMap),
    Txt(Vec<String>),
}

/// 统计任务原始数据的条目数（用于日志与展示）。
pub fn input_count(input: &InputSource) -> usize {
    match input {
        InputSource::Kv(m) => m.len(),
        InputSource::Tpp(m) => total_count(m),
        InputSource::Srt(m) => m.len(),
        InputSource::Txt(l) => l.len(),
    }
}

/// 从任意路径读取待翻译文件。
pub fn load_input(path: &Path, ty: TranslateType) -> Result<InputSource, AppError> {
    match ty {
        TranslateType::Kv => Ok(InputSource::Kv(load_json::<StrMap>(path)?)),
        TranslateType::Srt => Ok(InputSource::Srt(load_srt(path)?)),
        TranslateType::Txt => Ok(InputSource::Txt(load_txt(path)?)),
        TranslateType::Tpp => Ok(InputSource::Tpp(load_csv_folder(path)?)),
        TranslateType::Unknow => Err(AppError::known("不支持的翻译文件类型")),
    }
}

/// 合并任务数据（供 UI 直接调用）。
pub fn merge_task(
    paths: &AppPaths,
    dic_name: &str,
    file_name: &str,
    ty: TranslateType,
) -> Result<(), AppError> {
    match ty {
        TranslateType::Kv => KvData::load(paths, dic_name)?.merge(paths, dic_name, file_name),
        TranslateType::Tpp => TppData::load(paths, dic_name, file_name)?.merge(paths, dic_name, file_name),
        TranslateType::Srt => SrtData::load(paths, dic_name)?.merge(paths, dic_name, file_name),
        TranslateType::Txt => TxtData::load(paths, dic_name)?.merge(paths, dic_name, file_name),
        TranslateType::Unknow => Err(AppError::known("不支持的翻译文件类型")),
    }
}

/// 保存任务的成功/失败记录文件。
pub fn save_task_records(
    paths: &AppPaths,
    dic_name: &str,
    ty: TranslateType,
    data: &TranslateData,
) -> Result<(), AppError> {
    match (ty, data) {
        (TranslateType::Kv, TranslateData::Kv(d)) => {
            d.save_successful(paths, dic_name)?;
            d.save_failed(paths, dic_name)?;
        }
        (TranslateType::Tpp, TranslateData::Tpp(d)) => {
            d.save_successful(paths, dic_name)?;
            d.save_failed(paths, dic_name)?;
        }
        (TranslateType::Srt, TranslateData::Srt(d)) => {
            d.save_successful(paths, dic_name)?;
            d.save_failed(paths, dic_name)?;
        }
        (TranslateType::Txt, TranslateData::Txt(d)) => {
            d.save_successful(paths, dic_name)?;
            d.save_failed(paths, dic_name)?;
        }
        _ => {}
    }
    Ok(())
}

/// 将已存在的任务目录恢复到列表中：读取配置文件。
pub fn load_task_config(paths: &AppPaths, dic_name: &str) -> Result<crate::model::TaskConfig, AppError> {
    load_json(&paths.task_dir(dic_name).join("配置文件.json"))
}
