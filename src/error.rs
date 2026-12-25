use std::fmt;

/// 应用内统一错误类型，区分原版中的几类已知错误。
#[derive(Debug, Clone)]
pub enum AppError {
    /// 业务上可预期的错误，直接把消息展示给用户。
    Known(String),
    /// 加载文件失败。
    FileLoad(String),
    /// 保存文件失败。
    FileSave(String),
    /// 任务目录缺失。
    DicNotFound(String),
    /// 用户取消/暂停。
    Cancelled(String),
}

impl AppError {
    pub fn known(msg: impl Into<String>) -> Self {
        Self::Known(msg.into())
    }

    pub fn file_load(msg: impl Into<String>) -> Self {
        Self::FileLoad(msg.into())
    }

    pub fn file_save(msg: impl Into<String>) -> Self {
        Self::FileSave(msg.into())
    }

    pub fn dic_not_found(msg: impl Into<String>) -> Self {
        Self::DicNotFound(msg.into())
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled(_))
    }

    pub fn message(&self) -> String {
        match self {
            Self::Known(m) | Self::FileLoad(m) | Self::FileSave(m) | Self::DicNotFound(m) | Self::Cancelled(m) => {
                m.clone()
            }
        }
    }

    /// 日志中展示的错误描述，与 ExpandedFuncs.TryExceptions 的分类一致。
    pub fn log_line(&self) -> String {
        match self {
            Self::DicNotFound(m) => format!("未找到文件夹错误:{m}"),
            Self::FileLoad(m) => format!("加载文件错误:{m}"),
            Self::FileSave(m) => format!("保存文件错误:{m}"),
            Self::Known(m) => format!("错误:{m}"),
            Self::Cancelled(m) => format!("错误:{m}"),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::Known(format!("文件操作失败: {err}"))
    }
}

impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        Self::Known(err.to_string())
    }
}
