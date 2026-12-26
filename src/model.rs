use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

/// 翻译文件类型，数值与原版 C# 枚举保持一致，便于读取旧配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize_repr, Deserialize_repr, Default)]
#[repr(u8)]
pub enum TranslateType {
    #[default]
    Unknow = 0,
    Kv = 1,
    Tpp = 2,
    Srt = 3,
    Txt = 4,
}

impl TranslateType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Kv => "MTool (json)",
            Self::Tpp => "Translator++ (csv 文件夹)",
            Self::Srt => "字幕 (srt)",
            Self::Txt => "文本 (txt)",
            Self::Unknow => "未知类型",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Kv => "JSON",
            Self::Tpp => "T++",
            Self::Srt => "SRT",
            Self::Txt => "TXT",
            Self::Unknow => "未知",
        }
    }

    pub fn from_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            ".json" => Self::Kv,
            ".srt" => Self::Srt,
            ".txt" => Self::Txt,
            _ => Self::Unknow,
        }
    }
}

/// 任务状态，数值与原版 C# 枚举保持一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize_repr, Deserialize_repr, Default)]
#[repr(u8)]
pub enum TaskState {
    #[default]
    Initialized = 0,
    Cleaning = 1,
    WaitTranslate = 2,
    Translating = 3,
    WaitPause = 4,
    Pause = 5,
    WaitMerge = 6,
    Merging = 7,
    Completed = 8,
}

impl TaskState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Initialized => "待配置",
            Self::Cleaning => "清理数据中",
            Self::WaitTranslate => "等待翻译",
            Self::Translating => "翻译中",
            Self::WaitPause => "正在暂停",
            Self::Pause => "已暂停",
            Self::WaitMerge => "等待合并",
            Self::Merging => "正在合并",
            Self::Completed => "已完成",
        }
    }

    /// 应用重启后，进行中或排队中的瞬时状态统一收敛为已暂停，等待用户重新开始。
    pub fn normalize_after_restart(self) -> Self {
        match self {
            Self::Cleaning | Self::Translating | Self::WaitPause | Self::Merging | Self::WaitTranslate => {
                Self::Pause
            }
            other => other,
        }
    }
}

/// 通讯器类型，数值与原版一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize_repr, Deserialize_repr, Default)]
#[repr(u8)]
pub enum CommunicatorType {
    #[default]
    Llama = 0,
    OpenAI = 1,
}

impl CommunicatorType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Llama => "本地模型 (GGUF)",
            Self::OpenAI => "OpenAI 兼容接口",
        }
    }
}

/// 模板类型，数值与原版一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize_repr, Deserialize_repr, Default)]
#[repr(u8)]
pub enum TemplateType {
    #[default]
    Unknow = 0,
    Replace = 1,
    Prompt = 2,
    Clean = 3,
    Verification = 4,
    Instruct = 5,
    TemplateConfig = 6,
    Communicator = 7,
}

impl TemplateType {
    pub fn folder_name(self) -> Option<&'static str> {
        match self {
            Self::Replace => Some("名词替换"),
            Self::Prompt => Some("提示词"),
            Self::Clean => Some("清理规则"),
            Self::Verification => Some("校验规则"),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Replace | Self::Prompt | Self::TemplateConfig | Self::Communicator => "json",
            Self::Clean | Self::Verification | Self::Instruct => "csx",
            Self::Unknow => "",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ExampleDialogue {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
}

impl ExampleDialogue {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Some(role.into()),
            content: Some(content.into()),
        }
    }

    pub fn role_str(&self) -> &str {
        self.role.as_deref().unwrap_or("")
    }

    pub fn content_str(&self) -> &str {
        self.content.as_deref().unwrap_or("")
    }
}

/// 一次翻译请求的采样参数。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct TranslateParams {
    pub max_tokens: u32,
    pub temperature: f64,
    pub frequency_penalty: f64,
    pub presence_penalty: f64,
    pub top_p: f64,
    pub stops: Vec<String>,
}

impl Default for TranslateParams {
    fn default() -> Self {
        // 与 ConfigSave_TranslatePrams 的默认值一致
        Self {
            max_tokens: 0,
            temperature: 0.0,
            frequency_penalty: 0.0,
            presence_penalty: 0.0,
            top_p: 0.9,
            stops: Vec::new(),
        }
    }
}

impl TranslateParams {
    /// 界面新建配置时使用的默认值（对应 ViewModel_TranslatePrams）。
    pub fn ui_default() -> Self {
        Self {
            max_tokens: 1024,
            temperature: 0.6,
            frequency_penalty: 0.0,
            presence_penalty: 0.0,
            top_p: 0.9,
            stops: vec![
                "\n###".to_string(),
                "\n\n".to_string(),
                "[PAD151645]".to_string(),
                "<|im_end|>".to_string(),
            ],
        }
    }

    pub fn clamp(&mut self) {
        self.max_tokens = self.max_tokens.clamp(1, 8192);
        self.temperature = self.temperature.clamp(0.0, 2.0);
        self.frequency_penalty = self.frequency_penalty.clamp(-2.0, 2.0);
        self.presence_penalty = self.presence_penalty.clamp(-2.0, 2.0);
        self.top_p = self.top_p.clamp(0.0, 1.0);
    }
}

/// 模板配置文件（对应 ConfigSave_DefaultTemplate）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct DefaultTemplateConfig {
    pub template_dic: Option<String>,
    pub prompt_template: Option<String>,
    pub replace_template: Option<String>,
    pub verification_template: Option<String>,
    pub clean_template: Option<String>,
    pub history_count: i32,
    #[serde(rename = "TranslatePrams_FirstMult")]
    pub params_mult: TranslateParams,
    #[serde(rename = "TranslatePrams_FirstSingle")]
    pub params_single: TranslateParams,
    #[serde(rename = "TranslatePrams_Retry")]
    pub params_retry: TranslateParams,
}

impl Default for DefaultTemplateConfig {
    fn default() -> Self {
        Self {
            template_dic: None,
            prompt_template: None,
            replace_template: None,
            verification_template: None,
            clean_template: None,
            history_count: 0,
            params_mult: TranslateParams::default(),
            params_single: TranslateParams::default(),
            params_retry: TranslateParams::default(),
        }
    }
}

impl DefaultTemplateConfig {
    pub fn ui_default() -> Self {
        Self {
            template_dic: None,
            prompt_template: None,
            replace_template: None,
            verification_template: None,
            clean_template: None,
            history_count: 5,
            params_mult: TranslateParams::ui_default(),
            params_single: TranslateParams::ui_default(),
            params_retry: TranslateParams::ui_default(),
        }
    }

    pub fn clamp(&mut self) {
        self.history_count = self.history_count.clamp(0, 50);
        self.params_mult.clamp();
        self.params_single.clamp();
        self.params_retry.clamp();
    }
}

/// 任务配置（对应 ConfigSave_Translate）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct TaskConfig {
    pub file_name: String,
    pub template_config: Option<String>,
    pub translate_type: TranslateType,
    pub progress: f64,
    pub replaces: IndexMap<String, String>,
    pub state: TaskState,
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self {
            file_name: String::new(),
            template_config: None,
            translate_type: TranslateType::Unknow,
            progress: 0.0,
            replaces: IndexMap::new(),
            state: TaskState::Initialized,
        }
    }
}

/// 通讯器配置（对应 ConfigSave_Communicator）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct CommunicatorConfig {
    pub communicator_type: CommunicatorType,
    pub model_path: String,
    pub instruct_template_name: Option<String>,
    pub gpu_layer_count: i32,
    pub context_size: u32,
    pub flash_attention: bool,
    pub auto_load_model: bool,
    pub model: String,
    pub api_key: String,
    #[serde(rename = "ServerURL")]
    pub server_url: String,
    #[serde(rename = "ExpendedParams")]
    pub extended_params: String,
}

impl Default for CommunicatorConfig {
    fn default() -> Self {
        Self {
            communicator_type: CommunicatorType::Llama,
            model_path: String::new(),
            instruct_template_name: None,
            gpu_layer_count: -1,
            context_size: 2048,
            flash_attention: false,
            auto_load_model: false,
            model: String::new(),
            api_key: String::new(),
            server_url: "http://127.0.0.1:5000".to_string(),
            extended_params: String::new(),
        }
    }
}

impl CommunicatorConfig {
    /// 新建加载器模板时使用的默认配置（对应 ViewModel_Communicator.Create）。
    pub fn new_template() -> Self {
        Self {
            communicator_type: CommunicatorType::OpenAI,
            server_url: "http://127.0.0.1:5000/v1".to_string(),
            ..Default::default()
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self.communicator_type {
            CommunicatorType::OpenAI => {
                let url = self.server_url.trim();
                if url.is_empty() {
                    return Err("必须输入远程URL！".to_string());
                }
                if reqwest::Url::parse(url).is_err() || !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("请输入有效的远程URL！".to_string());
                }
                Ok(())
            }
            CommunicatorType::Llama => {
                if self.model_path.trim().is_empty() {
                    return Err("必须设置模型路径".to_string());
                }
                Ok(())
            }
        }
    }
}

/// 设置页面参数（对应 ConfigSave_Set）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct SettingsConfig {
    #[serde(rename = "DefaultTemplate_MTool")]
    pub default_template_mtool: Option<String>,
    #[serde(rename = "DefaultTemplate_Tpp")]
    pub default_template_tpp: Option<String>,
    #[serde(rename = "DefaultTemplate_Srt")]
    pub default_template_srt: Option<String>,
    #[serde(rename = "DefaultTemplate_Txt")]
    pub default_template_txt: Option<String>,
    pub enable_email: bool,
    pub email_address: String,
    pub email_password: String,
    pub smtp_address: String,
    pub smtp_port: u16,
    #[serde(rename = "SmtpUseSSL")]
    pub smtp_use_ssl: bool,
    pub translate_failed_again: bool,
    pub translate_failed_times: i32,
    pub auto_shutdown: bool,
    pub disable_thinking: bool,
    /// 并发翻译线程数（对应参考项目的 max_workers，范围 1 - 64）。
    pub max_workers: i32,
}

impl Default for SettingsConfig {
    fn default() -> Self {
        Self {
            default_template_mtool: Some("游戏 日→中 ChatML".to_string()),
            default_template_tpp: Some("游戏 日→中 ChatML".to_string()),
            default_template_srt: Some("字幕 日→中 ChatML".to_string()),
            default_template_txt: Some("文本 日→中 ChatML".to_string()),
            enable_email: false,
            email_address: String::new(),
            email_password: String::new(),
            smtp_address: "smtp.qq.com".to_string(),
            smtp_port: 587,
            smtp_use_ssl: true,
            translate_failed_again: false,
            translate_failed_times: 3,
            auto_shutdown: false,
            disable_thinking: false,
            max_workers: 4,
        }
    }
}

impl SettingsConfig {
    pub fn default_template_for(&self, ty: TranslateType) -> Option<&str> {
        match ty {
            TranslateType::Kv => self.default_template_mtool.as_deref(),
            TranslateType::Tpp => self.default_template_tpp.as_deref(),
            TranslateType::Srt => self.default_template_srt.as_deref(),
            TranslateType::Txt => self.default_template_txt.as_deref(),
            TranslateType::Unknow => None,
        }
    }

    pub fn set_default_template_for(&mut self, ty: TranslateType, name: Option<String>) {
        match ty {
            TranslateType::Kv => self.default_template_mtool = name,
            TranslateType::Tpp => self.default_template_tpp = name,
            TranslateType::Srt => self.default_template_srt = name,
            TranslateType::Txt => self.default_template_txt = name,
            TranslateType::Unknow => {}
        }
    }
}

/// 基础配置（对应 ConfigSave_Base，保存于 Config.json）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "PascalCase")]
pub struct AppConfig {
    pub agreed_statement: bool,
    pub set: SettingsConfig,
    pub default_communicator: Option<String>,
    /// 界面外观偏好："light" / "dark"，缺省跟随系统。
    pub appearance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateItem {
    pub name: String,
    pub kind: TemplateType,
}

impl TemplateItem {
    pub fn new(name: impl Into<String>, kind: TemplateType) -> Self {
        Self {
            name: name.into(),
            kind,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TemplateDic {
    pub name: String,
    pub clean: Vec<TemplateItem>,
    pub prompt: Vec<TemplateItem>,
    pub replace: Vec<TemplateItem>,
    pub verification: Vec<TemplateItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenerateFileType {
    Source,
    Cleaned,
    Successful,
    Failed,
    Merged,
    Config,
}

/// 生成文件类型的展示名（日志用）。
impl GenerateFileType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "原始数据",
            Self::Cleaned => "清理后的数据",
            Self::Successful => "翻译成功",
            Self::Failed => "翻译失败",
            Self::Merged => "合并结果",
            Self::Config => "配置文件",
        }
    }
}

/// 运行时翻译任务（由 TaskConfig 派生，附带界面状态）。
#[derive(Debug, Clone)]
pub struct TaskView {
    pub dic_name: String,
    pub config: TaskConfig,
    pub speed: f64,
    /// 用于列表 key，稳定不变。
    pub id: String,
}

impl TaskView {
    pub fn new(dic_name: String, config: TaskConfig) -> Self {
        Self {
            id: dic_name.clone(),
            dic_name,
            config,
            speed: 0.0,
        }
    }
}
