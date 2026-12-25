use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use include_dir::{Dir, include_dir};

use crate::model::{GenerateFileType, TemplateType, TranslateType};

static EMBEDDED_ASSETS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/assets");

pub const TRANSLATED_DATA_DIR: &str = "翻译数据";
pub const TEMPLATES_DIR: &str = "模板";
pub const COMMUNICATOR_DIR: &str = "加载器";
pub const INSTRUCT_DIR: &str = "加载器/内置加载器/对话格式";
pub const CONFIG_FILE: &str = "Config.json";

/// 应用数据目录布局，与原版 C# 的 PublicParams 保持一致。
#[derive(Debug, Clone)]
pub struct AppPaths {
    base: PathBuf,
}

impl AppPaths {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    /// 默认以可执行文件所在目录作为数据根目录；可用 AI_TRANSLATOR_HOME 覆盖。
    pub fn from_env() -> Self {
        if let Some(home) = std::env::var_os("AI_TRANSLATOR_HOME") {
            return Self::new(PathBuf::from(home));
        }
        let base = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        Self::new(base)
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn translated_dir(&self) -> PathBuf {
        self.base.join(TRANSLATED_DATA_DIR)
    }

    pub fn templates_dir(&self) -> PathBuf {
        self.base.join(TEMPLATES_DIR)
    }

    pub fn template_dic_dir(&self, dic_name: &str) -> PathBuf {
        self.templates_dir().join(dic_name)
    }

    pub fn communicator_dir(&self) -> PathBuf {
        self.base.join(COMMUNICATOR_DIR)
    }

    pub fn instruct_dir(&self) -> PathBuf {
        self.base.join(INSTRUCT_DIR)
    }

    pub fn config_path(&self) -> PathBuf {
        self.base.join(CONFIG_FILE)
    }

    pub fn task_dir(&self, dic_name: &str) -> PathBuf {
        self.translated_dir().join(dic_name)
    }

    /// 生成单个数据文件的路径（不含 Merged，Merged 依赖原文件名）。
    pub fn data_file(&self, dic_name: &str, ty: TranslateType, kind: GenerateFileType) -> PathBuf {
        let dir = self.task_dir(dic_name);
        match ty {
            TranslateType::Kv => match kind {
                GenerateFileType::Config => dir.join("配置文件.json"),
                GenerateFileType::Source => dir.join("原始数据.json"),
                GenerateFileType::Cleaned => dir.join("清理后的数据.json"),
                GenerateFileType::Successful => dir.join("翻译成功.json"),
                GenerateFileType::Failed => dir.join("翻译失败.json"),
                GenerateFileType::Merged => dir,
            },
            TranslateType::Srt => match kind {
                GenerateFileType::Config => dir.join("配置文件.json"),
                GenerateFileType::Source => dir.join("原始数据.srt"),
                GenerateFileType::Cleaned => dir.join("清理后的数据.srt"),
                GenerateFileType::Successful => dir.join("翻译成功.srt"),
                GenerateFileType::Failed => dir.join("翻译失败.srt"),
                GenerateFileType::Merged => dir,
            },
            TranslateType::Txt => match kind {
                GenerateFileType::Config => dir.join("配置文件.json"),
                GenerateFileType::Source => dir.join("原始数据.txt"),
                GenerateFileType::Cleaned => dir.join("清理后的数据.txt"),
                GenerateFileType::Successful => dir.join("翻译成功.json"),
                GenerateFileType::Failed => dir.join("翻译失败.json"),
                GenerateFileType::Merged => dir,
            },
            TranslateType::Tpp => match kind {
                GenerateFileType::Config => dir.join("配置文件.json"),
                GenerateFileType::Source => dir.join("原始数据"),
                GenerateFileType::Cleaned => dir.join("清理后的数据.json"),
                GenerateFileType::Successful => dir.join("翻译成功.json"),
                GenerateFileType::Failed => dir.join("翻译失败.json"),
                GenerateFileType::Merged => dir,
            },
            TranslateType::Unknow => dir.join("未知"),
        }
    }

    /// 合并结果保存位置：翻译数据/{dic}/{原文件名}。
    pub fn merged_file(&self, dic_name: &str, file_name: &str) -> PathBuf {
        self.task_dir(dic_name).join(file_name)
    }

    pub fn template_config_file(&self, name: &str) -> PathBuf {
        self.templates_dir().join(format!("{name}.json"))
    }

    pub fn communicator_file(&self, name: &str) -> PathBuf {
        self.communicator_dir().join(format!("{name}.json"))
    }

    /// 按模板类型与模板目录名解析模板文件路径。
    pub fn template_file(&self, dic_name: &str, ty: TemplateType, name: &str) -> PathBuf {
        match ty {
            TemplateType::Replace => self
                .template_dic_dir(dic_name)
                .join("名词替换")
                .join(format!("{name}.json")),
            TemplateType::Prompt => self
                .template_dic_dir(dic_name)
                .join("提示词")
                .join(format!("{name}.json")),
            TemplateType::Clean => self
                .template_dic_dir(dic_name)
                .join("清理规则")
                .join(format!("{name}.csx")),
            TemplateType::Verification => self
                .template_dic_dir(dic_name)
                .join("校验规则")
                .join(format!("{name}.csx")),
            TemplateType::Instruct => self.instruct_dir().join(format!("{name}.csx")),
            TemplateType::TemplateConfig => self.template_config_file(name),
            TemplateType::Communicator => self.communicator_file(name),
            TemplateType::Unknow => self.base.join(name),
        }
    }

    /// 确保数据目录存在，并在首次运行时释放内置模板与加载器配置。
    pub fn ensure_layout(&self) -> Result<()> {
        fs::create_dir_all(&self.base).with_context(|| format!("创建目录失败: {}", self.base.display()))?;
        fs::create_dir_all(self.translated_dir())?;
        fs::create_dir_all(self.templates_dir())?;
        fs::create_dir_all(self.communicator_dir())?;
        fs::create_dir_all(self.base.join("内置参数"))?;
        extract_embedded(&EMBEDDED_ASSETS, &self.base)?;
        Ok(())
    }
}

fn extract_embedded(dir: &Dir<'static>, target: &Path) -> Result<()> {
    for file in dir.files() {
        // 跳过应用图标，不需要写入数据目录
        let rel = file.path();
        if rel.extension().and_then(|e| e.to_str()) == Some("ico") {
            continue;
        }
        let dest = target.join(rel);
        if dest.exists() {
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, file.contents()).with_context(|| format!("释放内置文件失败: {}", dest.display()))?;
    }
    for sub in dir.dirs() {
        extract_embedded(sub, target)?;
    }
    Ok(())
}
