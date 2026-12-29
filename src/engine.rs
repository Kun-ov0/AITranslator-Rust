use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_channel::Sender;
use indexmap::IndexMap;
use serde::Serialize;
use tokio::sync::watch;

use crate::data::{TranslateData, clean_data, merge_task};
use crate::error::AppError;
use crate::model::{
    CommunicatorConfig, CommunicatorType, DefaultTemplateConfig, ExampleDialogue, TaskState,
    TranslateParams, TranslateType,
};
use crate::paths::AppPaths;
use crate::persist::{
    SrtEntry, calculate_newline_positions, insert_newlines, load_json,
};
use crate::rules::{
    CleanRule, VerificationRule, is_code_or_noise, is_short_label, should_skip_translation,
};

/// 引擎向界面推送的事件。
#[derive(Debug, Clone)]
pub enum EngineEvent {
    Log(String),
    TaskState {
        dic: String,
        state: TaskState,
        progress: Option<f64>,
        speed: Option<f64>,
    },
    TaskFinished {
        dic: String,
        outcome: TaskOutcome,
    },
    ModelStatus(ModelStatus),
    ManualFinished {
        id: u64,
        result: Result<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskOutcome {
    Completed,
    NeedMerge,
    Paused { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelStatus {
    Unloaded,
    Loading,
    Loaded { port: u16 },
    Error(String),
}

/// 可克隆的取消令牌，基于 watch 通道，避免竞态。
#[derive(Clone)]
pub struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        let _ = rx.wait_for(|v| *v).await;
    }
}

/// 一次翻译任务所需的完整快照，由界面在启动任务时组装。
#[derive(Debug, Clone)]
pub struct TaskJob {
    pub dic_name: String,
    pub file_name: String,
    pub translate_type: TranslateType,
    pub template: DefaultTemplateConfig,
    pub replaces: IndexMap<String, String>,
    pub example: Vec<ExampleDialogue>,
    pub clean_rule: CleanRule,
    pub verification_rule: VerificationRule,
    pub communicator: CommunicatorConfig,
    pub translate_failed_again: bool,
    pub translate_failed_times: i32,
    pub disable_thinking: bool,
    pub max_workers: usize,
}

#[derive(Debug, Clone)]
pub struct ManualRequest {
    pub id: u64,
    pub input: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub params: TranslateParams,
    pub communicator: CommunicatorConfig,
    pub disable_thinking: bool,
}

struct LlamaServer {
    child: Child,
    port: u16,
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 后台翻译引擎：持有 tokio 运行时、HTTP 客户端、本地模型子进程与取消令牌。
pub struct Engine {
    paths: AppPaths,
    tx: Sender<EngineEvent>,
    rt: tokio::runtime::Runtime,
    cancels: Mutex<HashMap<String, CancelToken>>,
    llama: Mutex<Option<LlamaServer>>,
    model_loading: AtomicBool,
    next_manual_id: AtomicU64,
}

impl Engine {
    pub fn new(paths: AppPaths, tx: Sender<EngineEvent>) -> Arc<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("创建 tokio 运行时失败");
        Arc::new(Self {
            paths,
            tx,
            rt,
            cancels: Mutex::new(HashMap::new()),
            llama: Mutex::new(None),
            model_loading: AtomicBool::new(false),
            next_manual_id: AtomicU64::new(1),
        })
    }

    pub fn emit(&self, event: EngineEvent) {
        let _ = self.tx.try_send(event);
    }

    pub fn log(&self, message: impl Into<String>) {
        self.emit(EngineEvent::Log(message.into()));
    }

    pub fn llama_port(&self) -> Option<u16> {
        self.llama.lock().ok().and_then(|g| g.as_ref().map(|s| s.port))
    }

    pub fn is_model_loaded(&self) -> bool {
        self.llama_port().is_some()
    }

    pub fn is_model_loading(&self) -> bool {
        self.model_loading.load(Ordering::SeqCst)
    }

    pub fn allocate_manual_id(&self) -> u64 {
        self.next_manual_id.fetch_add(1, Ordering::SeqCst)
    }

    /// 取消指定任务的翻译。
    pub fn cancel_task(&self, dic_name: &str) {
        if let Ok(map) = self.cancels.lock() {
            if let Some(token) = map.get(dic_name) {
                token.cancel();
            }
        }
    }

    /// 启动翻译任务（异步执行）。
    pub fn start_task(self: &Arc<Self>, job: TaskJob) {
        let dic = job.dic_name.clone();
        let client_result = self.build_client(&job.communicator, job.disable_thinking);
        let client = match client_result {
            Ok(c) => c,
            Err(err) => {
                let message = format!("{} 翻译暂停", err.message());
                self.log(format!("[{now}]{message}"));
                self.emit(EngineEvent::TaskFinished {
                    dic,
                    outcome: TaskOutcome::Paused { message },
                });
                return;
            }
        };

        let cancel = CancelToken::new();
        if let Ok(mut map) = self.cancels.lock() {
            map.insert(dic.clone(), cancel.clone());
        }
        let engine = self.clone();
        let verification = job.verification_rule;
        let example = job.example.clone();
        let replaces = job.replaces.clone();
        let data = TranslateData::empty(job.translate_type);
        let runner = TaskRunner {
            paths: self.paths.clone(),
            tx: self.tx.clone(),
            job,
            cancel,
            client,
            verification,
            example,
            replaces,
            history: VecDeque::new(),
            data,
            had_request_error: false,
        };
        self.rt.spawn(async move {
            runner.run().await;
            if let Ok(mut map) = engine.cancels.lock() {
                map.remove(&dic);
            }
        });
    }

    /// 手动翻译（异步执行）。
    pub fn translate_manual(self: &Arc<Self>, request: ManualRequest) {
        let client_result = self.build_client(&request.communicator, request.disable_thinking);
        let client = match client_result {
            Ok(c) => c,
            Err(err) => {
                self.emit(EngineEvent::ManualFinished {
                    id: request.id,
                    result: Err(err.message()),
                });
                return;
            }
        };
        let cancel = CancelToken::new();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let headers = vec![ExampleDialogue::new("system", request.system_prompt)];
            let input = format!("{}{}", request.user_prompt, request.input);
            let result = client
                .translate(&request.params, &headers, &[], &input, &cancel)
                .await
                .map_err(|err| err.message());
            let _ = tx.try_send(EngineEvent::ManualFinished {
                id: request.id,
                result,
            });
        });
    }

    fn build_client(
        &self,
        config: &CommunicatorConfig,
        disable_thinking: bool,
    ) -> Result<OpenAiClient, AppError> {
        match config.communicator_type {
            CommunicatorType::OpenAI => {
                config.validate().map_err(AppError::known)?;
                OpenAiClient::new(
                    &config.server_url,
                    &config.api_key,
                    &config.model,
                    &config.extended_params,
                    disable_thinking,
                    false,
                    self.tx.clone(),
                )
            }
            CommunicatorType::Llama => {
                let port = self
                    .llama_port()
                    .ok_or_else(|| AppError::known("请先加载模型！"))?;
                OpenAiClient::new(
                    &format!("http://127.0.0.1:{port}/v1"),
                    "",
                    "local",
                    "",
                    disable_thinking,
                    true,
                    self.tx.clone(),
                )
            }
        }
    }

    /// 加载本地 GGUF 模型：启动 llama-server 子进程并等待健康检查通过。
    pub fn load_model(self: &Arc<Self>, config: CommunicatorConfig) {
        if self.model_loading.swap(true, Ordering::SeqCst) {
            return;
        }
        let engine = self.clone();
        self.emit(EngineEvent::ModelStatus(ModelStatus::Loading));
        self.log(format!("[{now}]开始加载本地模型"));
        self.rt.spawn(async move {
            let result = engine.load_model_inner(&config).await;
            engine.model_loading.store(false, Ordering::SeqCst);
            match result {
                Ok(port) => {
                    engine.emit(EngineEvent::ModelStatus(ModelStatus::Loaded { port }));
                    engine.log(format!("[{now}]模型加载完成，服务端口 {port}"));
                }
                Err(message) => {
                    engine.emit(EngineEvent::ModelStatus(ModelStatus::Error(
                        message.clone(),
                    )));
                    engine.log(format!("[{now}]{message}"));
                }
            }
        });
    }

    async fn load_model_inner(&self, config: &CommunicatorConfig) -> Result<u16, String> {
        let model_path = PathBuf::from(config.model_path.trim());
        if config.model_path.trim().is_empty() || !model_path.is_file() {
            return Err("模型文件不存在".to_string());
        }
        let server_exe = find_llama_server(self.paths.base())
            .ok_or_else(|| "模型加载库不存在，请将 llama-server(.exe) 放入软件目录或加入 PATH".to_string())?;

        // 如果已有旧进程，先释放
        if let Ok(mut guard) = self.llama.lock() {
            *guard = None;
        }

        let port = find_free_port().map_err(|e| format!("分配本地端口失败: {e}"))?;
        let log_path = self.paths.base().join("llama-server.log");
        let stderr = File::create(&log_path).map_err(|e| format!("创建模型日志失败: {e}"))?;

        let mut cmd = Command::new(&server_exe);
        cmd.arg("-m")
            .arg(&model_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("-c")
            .arg(config.context_size.max(1).to_string());
        if config.gpu_layer_count < 0 {
            cmd.arg("-ngl").arg("999");
        } else {
            cmd.arg("-ngl").arg(config.gpu_layer_count.to_string());
        }
        if config.flash_attention {
            cmd.arg("-fa");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 llama-server 失败: {e}"))?;

        let health_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| format!("创建健康检查客户端失败: {e}"))?;
        let health_url = format!("http://127.0.0.1:{port}/health");
        let started = Instant::now();
        let timeout = Duration::from_secs(240);

        loop {
            if let Ok(Some(status)) = child.try_wait() {
                let tail = tail_file(&log_path, 600);
                return Err(format!(
                    "模型加载失败，llama-server 已退出({status}){}",
                    if tail.is_empty() {
                        String::new()
                    } else {
                        format!(": {tail}")
                    }
                ));
            }
            match health_client.get(&health_url).send().await {
                Ok(resp) if resp.status().is_success() => break,
                _ => {}
            }
            if started.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err("加载模型超时，请检查模型文件或降低上下文长度后重试".to_string());
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        if let Ok(mut guard) = self.llama.lock() {
            *guard = Some(LlamaServer { child, port });
        }
        Ok(port)
    }

    pub fn unload_model(&self) {
        if let Ok(mut guard) = self.llama.lock() {
            *guard = None;
        }
        self.emit(EngineEvent::ModelStatus(ModelStatus::Unloaded));
        self.log(format!("[{now}]已卸载本地模型"));
    }

    /// 退出应用时释放本地模型进程。
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.llama.lock() {
            *guard = None;
        }
    }
}

/// 任务运行上下文。
struct TaskRunner {
    paths: AppPaths,
    tx: Sender<EngineEvent>,
    job: TaskJob,
    cancel: CancelToken,
    client: OpenAiClient,
    verification: VerificationRule,
    example: Vec<ExampleDialogue>,
    replaces: IndexMap<String, String>,
    history: VecDeque<ExampleDialogue>,
    data: TranslateData,
    /// 主阶段是否出现过请求级错误（限流/超时等），用于决定失败流转是否需要等待限流窗口。
    had_request_error: bool,
}

impl TaskRunner {
    fn emit(&self, event: EngineEvent) {
        let _ = self.tx.try_send(event);
    }

    fn log(&self, message: impl Into<String>) {
        self.emit(EngineEvent::Log(message.into()));
    }

    fn emit_state(&self, state: TaskState, progress: Option<f64>, speed: Option<f64>) {
        self.emit(EngineEvent::TaskState {
            dic: self.job.dic_name.clone(),
            state,
            progress,
            speed,
        });
    }

    async fn run(mut self) {
        match self.run_inner().await {
            Ok(TaskOutcome::Completed) => {
                self.log(format!("[{now}]翻译完成"));
                self.emit(EngineEvent::TaskFinished {
                    dic: self.job.dic_name.clone(),
                    outcome: TaskOutcome::Completed,
                });
            }
            Ok(TaskOutcome::NeedMerge) => {
                self.log(format!(
                    "[{now}]翻译完成，但存在翻译失败的文件，请手动翻译后合并"
                ));
                self.emit(EngineEvent::TaskFinished {
                    dic: self.job.dic_name.clone(),
                    outcome: TaskOutcome::NeedMerge,
                });
            }
            Ok(TaskOutcome::Paused { message }) => {
                self.emit(EngineEvent::TaskFinished {
                    dic: self.job.dic_name.clone(),
                    outcome: TaskOutcome::Paused { message },
                });
            }
            Err(err) => {
                let mut message = if err.is_cancelled() {
                    "按下暂停按钮".to_string()
                } else {
                    err.message()
                };
                if let Err(save_err) = self.save_files() {
                    message = format!("{message} {}", save_err.message());
                }
                let pause_message = format!("{message} 翻译暂停");
                self.log(format!("[{now}]{pause_message}"));
                self.emit(EngineEvent::TaskFinished {
                    dic: self.job.dic_name.clone(),
                    outcome: TaskOutcome::Paused {
                        message: pause_message,
                    },
                });
            }
        }
    }

    async fn run_inner(&mut self) -> Result<TaskOutcome, AppError> {
        self.data = TranslateData::load(
            &self.paths,
            &self.job.dic_name,
            &self.job.file_name,
            self.job.translate_type,
        )?;
        let progress = self.data.get_progress();
        self.emit_state(TaskState::Translating, Some(progress), None);

        if !self.data.is_cleaned() {
            self.log(format!("[{now}]开始清理"));
            self.emit_state(TaskState::Cleaning, None, None);
            let template_dic = self
                .job
                .template
                .template_dic
                .clone()
                .ok_or_else(|| AppError::known("请先配置模板文件夹"))?;
            let clean_name = self
                .job
                .template
                .clean_template
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| AppError::known("请先配置好清理规则模板"))?;
            let clean_path = self
                .paths
                .template_file(&template_dic, crate::model::TemplateType::Clean, &clean_name);
            if !clean_path.exists() {
                return Err(AppError::file_load(format!(
                    "清理模板文件[{clean_name}]不存在，请确认配置文件是否已被删除"
                )));
            }
            let rule = CleanRule::load(&clean_path)?;
            let cancel = self.cancel.clone();
            let is_cancelled = move || cancel.is_cancelled();
            clean_data(
                &self.paths,
                &self.job.dic_name,
                self.job.translate_type,
                &rule,
                &is_cancelled,
            )
            .map_err(|err| {
                if err.is_cancelled() {
                    AppError::Cancelled("按下暂停按钮".to_string())
                } else {
                    err
                }
            })?;
            self.data = TranslateData::load(
                &self.paths,
                &self.job.dic_name,
                &self.job.file_name,
                self.job.translate_type,
            )?;
        }

        self.emit_state(TaskState::Translating, None, None);
        self.log(format!("[{now}]开始翻译"));
        self.data.get_untranslated();
        self.history.clear();
        self.load_history();
        self.translate().await?;
        self.save_files()?;

        let times = if self.job.translate_failed_again {
            self.job.translate_failed_times.max(0)
        } else {
            0
        };
        let mut i = 0i32;
        loop {
            if self.data.failed_count() == 0 {
                self.merge_data()?;
                return Ok(TaskOutcome::Completed);
            }
            if i >= times {
                return Ok(TaskOutcome::NeedMerge);
            }
            self.log(format!("[{now}]开始第{}次重翻失败部分", i + 1));
            self.data.clear_failed();
            self.data.get_untranslated();
            self.translate().await?;
            self.save_files()?;
            i += 1;
        }
    }

    fn load_history(&mut self) {
        let history_count = self.job.template.history_count.max(0) as usize;
        if history_count == 0 {
            return;
        }
        match &self.data {
            TranslateData::Kv(d) => {
                let count = d.successful.len();
                let start = count.saturating_sub(history_count + 1);
                let items: Vec<(String, String)> = d
                    .successful
                    .iter()
                    .skip(start)
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (k, v) in items {
                    self.add_history(&k, &v);
                }
            }
            TranslateData::Tpp(d) => {
                let count = d.successful.len();
                let start = count.saturating_sub(history_count + 1);
                let items: Vec<(String, String)> = d
                    .successful
                    .iter()
                    .skip(start)
                    .map(|(k, v)| (k.clone(), v.clone().unwrap_or_default()))
                    .collect();
                for (k, v) in items {
                    self.add_history(&k, &v);
                }
            }
            TranslateData::Srt(d) => {
                let count = d.successful.len();
                let start = count.saturating_sub(history_count + 1);
                let cleaned = d.cleaned.clone().unwrap_or_default();
                let items: Vec<(String, String)> = d
                    .successful
                    .iter()
                    .skip(start)
                    .map(|(k, v)| {
                        let source = cleaned
                            .get(k)
                            .map(|e| e.text.clone())
                            .unwrap_or_else(|| k.to_string());
                        (source, v.text.clone())
                    })
                    .collect();
                for (k, v) in items {
                    self.add_history(&k, &v);
                }
            }
            TranslateData::Txt(d) => {
                let count = d.successful.len();
                let start = count.saturating_sub(history_count + 1);
                let cleaned = d.cleaned.clone().unwrap_or_default();
                let items: Vec<(String, String)> = d
                    .successful
                    .iter()
                    .skip(start)
                    .map(|(k, v)| {
                        let source = cleaned.get(*k).cloned().unwrap_or_else(|| k.to_string());
                        (source, v.clone())
                    })
                    .collect();
                for (k, v) in items {
                    self.add_history(&k, &v);
                }
            }
        }
    }

    fn add_history(&mut self, source: &str, translated: &str) {
        let history_count = self.job.template.history_count.max(0) as usize;
        if history_count == 0 {
            return;
        }
        // 原文被原样保留（代码/标签/跳过项）时不进入上下文，避免污染后续翻译。
        if source == translated || source.trim() == translated.trim() {
            return;
        }
        while self.history.len() >= history_count * 2 {
            self.history.pop_front();
        }
        self.history.push_back(ExampleDialogue::new(
            "user",
            format!("这里是你需要翻译的文本：{source}"),
        ));
        self.history
            .push_back(ExampleDialogue::new("assistant", translated));
    }

    // ===== 并发翻译（参考 MTool-Translator 的线程池 + 失败流转） =====

    /// 主翻译流程：按类型构建任务队列（单条/合并批次），交给并发工作池执行；
    /// 主阶段结束后对失败条目做低并发单条重试（失败流转）。
    async fn translate(&mut self) -> Result<(), AppError> {
        if self.example.is_empty() {
            return Err(AppError::known("提示词模板为空"));
        }
        self.skip_untranslatable();
        let workers = self.job.max_workers.clamp(1, 64);
        let jobs = match self.job.translate_type {
            TranslateType::Kv | TranslateType::Tpp => self.build_text_jobs(),
            TranslateType::Txt => self.build_txt_jobs(),
            TranslateType::Srt => self.build_srt_jobs(),
            TranslateType::Unknow => return Err(AppError::known("不支持的翻译文件类型")),
        };
        if !jobs.is_empty() {
            let history = self.history.clone();
            self.run_jobs(jobs, workers, &history, true).await?;
            self.save_files()?;
        }
        self.failure_flow(workers).await
    }

    /// 参考项目前置过滤：把数字/路径/代码标签等不需要翻译的条目直接保留原文，
    /// 不送入翻译队列，避免无意义的 API 请求和校验失败。
    fn skip_untranslatable(&mut self) {
        let mut skipped = 0usize;
        match &mut self.data {
            TranslateData::Kv(d) => {
                let keys: Vec<String> = d
                    .not_translated
                    .iter()
                    .filter(|(_, v)| should_skip_translation(v))
                    .map(|(k, _)| k.clone())
                    .collect();
                for key in keys {
                    if let Some(value) = d.not_translated.shift_remove(&key) {
                        d.successful.insert(key, value);
                        skipped += 1;
                    }
                }
            }
            TranslateData::Tpp(d) => {
                let keys: Vec<String> = d
                    .not_translated
                    .iter()
                    .filter(|(_, v)| should_skip_translation(v.as_deref().unwrap_or("")))
                    .map(|(k, _)| k.clone())
                    .collect();
                for key in keys {
                    if let Some(value) = d.not_translated.shift_remove(&key) {
                        d.successful.insert(key, value);
                        skipped += 1;
                    }
                }
            }
            TranslateData::Txt(d) => {
                let keys: Vec<usize> = d
                    .not_translated
                    .iter()
                    .filter(|(_, v)| should_skip_translation(v))
                    .map(|(k, _)| *k)
                    .collect();
                for key in keys {
                    if let Some(value) = d.not_translated.shift_remove(&key) {
                        d.successful.insert(key, value);
                        skipped += 1;
                    }
                }
            }
            TranslateData::Srt(d) => {
                let keys: Vec<usize> = d
                    .not_translated
                    .iter()
                    .filter(|(_, v)| should_skip_translation(&v.text))
                    .map(|(k, _)| *k)
                    .collect();
                for key in keys {
                    if let Some(entry) = d.not_translated.shift_remove(&key) {
                        d.successful.insert(key, entry);
                        skipped += 1;
                    }
                }
            }
        }
        // 已记录失败但实际无需翻译/原样保留的条目（如恢复历史任务时的旧失败记录），
        // 直接转为成功并保留原文。
        match &mut self.data {
            TranslateData::Kv(d) => {
                let keys: Vec<String> = d
                    .failed
                    .iter()
                    .filter(|(k, v)| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(*k))
                            .cloned()
                            .unwrap_or_else(|| (*v).clone());
                        should_skip_translation(&source)
                            || (v.trim() == source.trim() && is_short_label(&source))
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                for key in keys {
                    let source = d
                        .cleaned
                        .as_ref()
                        .and_then(|c| c.get(&key))
                        .cloned()
                        .unwrap_or_else(|| d.failed.get(&key).cloned().unwrap_or_default());
                    d.failed.shift_remove(&key);
                    d.successful.insert(key, source);
                    skipped += 1;
                }
            }
            TranslateData::Tpp(d) => {
                let keys: Vec<String> = d
                    .failed
                    .iter()
                    .filter(|(k, v)| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(*k))
                            .cloned()
                            .flatten()
                            .or_else(|| (*v).clone())
                            .unwrap_or_default();
                        let failed_text = v.as_deref().unwrap_or("");
                        should_skip_translation(&source)
                            || (failed_text.trim() == source.trim() && is_short_label(&source))
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                for key in keys {
                    let source = d
                        .cleaned
                        .as_ref()
                        .and_then(|c| c.get(&key))
                        .cloned()
                        .flatten()
                        .or_else(|| d.failed.get(&key).cloned().flatten())
                        .unwrap_or_default();
                    d.failed.shift_remove(&key);
                    d.successful.insert(key, Some(source));
                    skipped += 1;
                }
            }
            TranslateData::Txt(d) => {
                let keys: Vec<usize> = d
                    .failed
                    .iter()
                    .filter(|(k, v)| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(**k))
                            .cloned()
                            .unwrap_or_else(|| (*v).clone());
                        should_skip_translation(&source)
                            || (v.trim() == source.trim() && is_short_label(&source))
                    })
                    .map(|(k, _)| *k)
                    .collect();
                for key in keys {
                    let source = d
                        .cleaned
                        .as_ref()
                        .and_then(|c| c.get(key))
                        .cloned()
                        .unwrap_or_else(|| d.failed.get(&key).cloned().unwrap_or_default());
                    d.failed.shift_remove(&key);
                    d.successful.insert(key, source);
                    skipped += 1;
                }
            }
            TranslateData::Srt(d) => {
                let keys: Vec<usize> = d
                    .failed
                    .iter()
                    .filter(|(k, v)| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(*k))
                            .map(|e| e.text.clone())
                            .unwrap_or_else(|| v.text.clone());
                        should_skip_translation(&source)
                            || (v.text.trim() == source.trim() && is_short_label(&source))
                    })
                    .map(|(k, _)| *k)
                    .collect();
                for key in keys {
                    let mut entry = d
                        .cleaned
                        .as_ref()
                        .and_then(|c| c.get(&key))
                        .cloned()
                        .or_else(|| d.failed.get(&key).cloned());
                    if let Some(entry) = entry.as_mut() {
                        if let Some(cleaned) = d.cleaned.as_ref().and_then(|c| c.get(&key)) {
                            entry.text = cleaned.text.clone();
                        }
                    }
                    d.failed.shift_remove(&key);
                    if let Some(entry) = entry {
                        d.successful.insert(key, entry);
                        skipped += 1;
                    }
                }
            }
        }
        // 历史误译清理：已成功但按当前规则应直接保留原文的代码/标签类条目，恢复为原文。
        let mut restored = 0usize;
        match &mut self.data {
            TranslateData::Kv(d) => {
                if let Some(cleaned) = &d.cleaned {
                    let keys: Vec<String> = d
                        .successful
                        .iter()
                        .filter_map(|(k, v)| {
                            let source = cleaned.get(k)?;
                            (should_skip_translation(source) && v != source).then(|| k.clone())
                        })
                        .collect();
                    for key in keys {
                        if let Some(source) = cleaned.get(&key) {
                            d.successful.insert(key, source.clone());
                            restored += 1;
                        }
                    }
                }
            }
            TranslateData::Tpp(d) => {
                if let Some(cleaned) = &d.cleaned {
                    let keys: Vec<String> = d
                        .successful
                        .iter()
                        .filter_map(|(k, v)| {
                            let source = cleaned.get(k)?.as_deref()?;
                            let same = v.as_deref() == Some(source);
                            (should_skip_translation(source) && !same).then(|| k.clone())
                        })
                        .collect();
                    for key in keys {
                        if let Some(source) = cleaned.get(&key).cloned().flatten() {
                            d.successful.insert(key, Some(source));
                            restored += 1;
                        }
                    }
                }
            }
            TranslateData::Txt(d) => {
                if let Some(cleaned) = &d.cleaned {
                    let keys: Vec<usize> = d
                        .successful
                        .iter()
                        .filter_map(|(k, v)| {
                            let source = cleaned.get(*k)?;
                            (should_skip_translation(source) && v != source).then_some(*k)
                        })
                        .collect();
                    for key in keys {
                        if let Some(source) = cleaned.get(key).cloned() {
                            d.successful.insert(key, source);
                            restored += 1;
                        }
                    }
                }
            }
            TranslateData::Srt(d) => {
                if let Some(cleaned) = &d.cleaned {
                    let keys: Vec<usize> = d
                        .successful
                        .iter()
                        .filter_map(|(k, v)| {
                            let source = cleaned.get(k)?;
                            (should_skip_translation(&source.text) && v.text != source.text)
                                .then_some(*k)
                        })
                        .collect();
                    for key in keys {
                        if let Some(source) = cleaned.get(&key).cloned() {
                            d.successful.insert(key, source);
                            restored += 1;
                        }
                    }
                }
            }
        }
        if restored > 0 {
            self.log(format!(
                "[{now}]已将 {restored} 条误译的代码/标签类条目恢复为原文"
            ));
        }
        if skipped > 0 {
            self.log(format!(
                "[{now}]跳过 {skipped} 条不需要翻译的文本（数字/路径/代码标签等），直接保留原文"
            ));
        }
    }

    /// 失败流转：主翻译阶段结束后，失败条目改用低并发（最多 2 个 worker）逐条重试。
    /// 在线接口先等待 30 秒让限流窗口过去，本地模型无限流直接重试。
    async fn failure_flow(&mut self, workers: usize) -> Result<(), AppError> {
        let failed_jobs = self.build_failed_jobs();
        if failed_jobs.is_empty() {
            return Ok(());
        }
        let failed_entries: usize = failed_jobs
            .iter()
            .map(|job| match job {
                Job::TextBatch { items } => items.len(),
                Job::TxtBatch { items } => items.len(),
                Job::SrtSingle { .. } => 1,
            })
            .sum();
        let total = self.data.total_count();
        let success_count = self.data.successful_count();
        self.log(format!(
            "[{now}]主翻译阶段完成：{success_count}/{total} 条成功，{failed_entries} 条失败进入低并发重试..."
        ));
        let is_local = matches!(
            self.job.communicator.communicator_type,
            CommunicatorType::Llama
        );
        if is_local {
            self.log(format!(
                "[{now}]【失败流转】{failed_entries} 条失败，本地模型直接重试..."
            ));
        } else if self.had_request_error {
            self.log(format!(
                "[{now}]【失败流转】{failed_entries} 条失败，等待30秒让限流窗口过去..."
            ));
            for _ in 0..30 {
                sleep_cancellable(&self.cancel, Duration::from_secs(1)).await?;
            }
        } else {
            self.log(format!(
                "[{now}]【失败流转】{failed_entries} 条为校验未达标，直接低并发重试..."
            ));
        }
        let retry_workers = workers.min(2).max(1);
        self.log(format!(
            "[{now}]【失败流转】开始用{retry_workers}线程低并发重试{failed_entries}条..."
        ));
        let history = self.history.clone();
        self.run_jobs(failed_jobs, retry_workers, &history, false).await?;
        self.save_files()?;
        let remaining = self.data.failed_count();
        let retry_success = failed_entries.saturating_sub(remaining);
        self.log(format!(
            "[{now}]【失败流转】重试完成：{retry_success}/{failed_entries} 条成功，{remaining} 条仍失败"
        ));
        Ok(())
    }

    /// 构建 KV / TPP 任务：短条目按字符数合并成批次，单条与批次统一进入工作池。
    /// 实测阈值 300 相比 100 可减少约 62% 请求数，吞吐提升约 15%~20%。
    fn build_text_jobs(&self) -> Vec<Job> {
        const MAX_LENGTH: usize = 300;
        let entries: Vec<(String, String)> = match &self.data {
            TranslateData::Kv(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            TranslateData::Tpp(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (k.clone(), v.clone().unwrap_or_default()))
                .collect(),
            _ => return Vec::new(),
        };
        let total = entries.len();
        let mut jobs = Vec::new();
        let mut items: Vec<TextItem> = Vec::new();
        let mut length = 0usize;
        for (idx, (key, value)) in entries.into_iter().enumerate() {
            let value = apply_replaces(&self.replaces, value);
            length += value.chars().count();
            items.push(TextItem { key, source: value });
            if length >= MAX_LENGTH || idx + 1 == total {
                jobs.push(Job::TextBatch {
                    items: std::mem::take(&mut items),
                });
                length = 0;
            }
        }
        jobs
    }

    /// 构建 TXT 任务：短行按字符数合并，合并后的请求格式与原有逐条逻辑一致。
    fn build_txt_jobs(&self) -> Vec<Job> {
        const MAX_LENGTH: usize = 200;
        let entries: Vec<(usize, String)> = match &self.data {
            TranslateData::Txt(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            _ => return Vec::new(),
        };
        let total = entries.len();
        let mut jobs = Vec::new();
        let mut items: Vec<TxtItem> = Vec::new();
        let mut length = 0usize;
        for (idx, (key, value)) in entries.into_iter().enumerate() {
            let value = apply_replaces(&self.replaces, value);
            length += value.chars().count();
            items.push(TxtItem { key, source: value });
            if length > MAX_LENGTH || idx + 1 == total {
                jobs.push(Job::TxtBatch {
                    items: std::mem::take(&mut items),
                });
                length = 0;
            }
        }
        jobs
    }

    /// 构建 SRT 任务：每条字幕单独作为一个任务并发翻译。
    fn build_srt_jobs(&self) -> Vec<Job> {
        let entries: Vec<(usize, SrtEntry)> = match &self.data {
            TranslateData::Srt(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            _ => return Vec::new(),
        };
        entries
            .into_iter()
            .map(|(key, entry)| {
                let source = apply_replaces(&self.replaces, entry.text.clone());
                Job::SrtSingle { key, entry, source }
            })
            .collect()
    }

    /// 构建失败流转任务：从失败记录还原原文，逐条（不合并）重新翻译。
    fn build_failed_jobs(&self) -> Vec<Job> {
        match &self.data {
            TranslateData::Kv(d) => {
                let keys: Vec<String> = d.failed.keys().cloned().collect();
                keys.into_iter()
                    .map(|key| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(&key))
                            .cloned()
                            .or_else(|| d.failed.get(&key).cloned())
                            .unwrap_or_default();
                        Job::TextBatch {
                            items: vec![TextItem {
                                key,
                                source: apply_replaces(&self.replaces, source),
                            }],
                        }
                    })
                    .collect()
            }
            TranslateData::Tpp(d) => {
                let keys: Vec<String> = d.failed.keys().cloned().collect();
                keys.into_iter()
                    .map(|key| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(&key))
                            .cloned()
                            .flatten()
                            .or_else(|| d.failed.get(&key).cloned().flatten())
                            .unwrap_or_default();
                        Job::TextBatch {
                            items: vec![TextItem {
                                key,
                                source: apply_replaces(&self.replaces, source),
                            }],
                        }
                    })
                    .collect()
            }
            TranslateData::Txt(d) => {
                let keys: Vec<usize> = d.failed.keys().copied().collect();
                keys.into_iter()
                    .map(|key| {
                        let source = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(key))
                            .cloned()
                            .or_else(|| d.failed.get(&key).cloned())
                            .unwrap_or_default();
                        Job::TxtBatch {
                            items: vec![TxtItem {
                                key,
                                source: apply_replaces(&self.replaces, source),
                            }],
                        }
                    })
                    .collect()
            }
            TranslateData::Srt(d) => {
                let keys: Vec<usize> = d.failed.keys().copied().collect();
                keys.into_iter()
                    .filter_map(|key| {
                        let entry = d
                            .cleaned
                            .as_ref()
                            .and_then(|c| c.get(&key))
                            .cloned()
                            .or_else(|| d.failed.get(&key).cloned())?;
                        let source = apply_replaces(&self.replaces, entry.text.clone());
                        Some(Job::SrtSingle { key, entry, source })
                    })
                    .collect()
            }
        }
    }

    /// 并发执行任务队列：启动 workers 个异步 worker，谁完成谁回报，主循环统一汇总。
    /// 与参考项目 ThreadPoolExecutor + as_completed 的结构一致；单任务失败不会拖垮整个池。
    async fn run_jobs(
        &mut self,
        jobs: Vec<Job>,
        workers: usize,
        initial_history: &VecDeque<ExampleDialogue>,
        watchdog_enabled: bool,
    ) -> Result<(), AppError> {
        let total_jobs = jobs.len();
        if total_jobs == 0 {
            return Ok(());
        }
        let worker_count = workers.min(total_jobs).max(1);
        let queue = Arc::new(Mutex::new(VecDeque::from(jobs)));
        let ctx = Arc::new(WorkerContext {
            client: Arc::new(self.client.clone()),
            example: self.example.clone(),
            template: self.job.template.clone(),
            verification: self.verification,
            cancel: self.cancel.clone(),
            tx: self.tx.clone(),
            is_local: matches!(
                self.job.communicator.communicator_type,
                CommunicatorType::Llama
            ),
            error_count: AtomicUsize::new(0),
            request_errors: AtomicUsize::new(0),
        });
        let (result_tx, mut result_rx) =
            tokio::sync::mpsc::unbounded_channel::<Result<Vec<ItemOutcome>, AppError>>();
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let ctx = ctx.clone();
            let queue = queue.clone();
            let result_tx = result_tx.clone();
            let mut history = initial_history.clone();
            handles.push(tokio::spawn(async move {
                loop {
                    if ctx.cancel.is_cancelled() {
                        break;
                    }
                    let job = { queue.lock().unwrap().pop_front() };
                    let Some(job) = job else {
                        break;
                    };
                    match ctx.execute(job, &mut history).await {
                        Ok(outcomes) => {
                            if result_tx.send(Ok(outcomes)).is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            let cancelled = err.is_cancelled();
                            let _ = result_tx.send(Err(err));
                            if cancelled {
                                break;
                            }
                        }
                    }
                }
            }));
        }
        drop(result_tx);

        let last_progress = Arc::new(Mutex::new(Instant::now()));
        let watchdog = if watchdog_enabled {
            Some(spawn_watchdog(ctx.clone(), last_progress.clone()))
        } else {
            None
        };

        let cancel = self.cancel.clone();
        let mut result: Result<(), AppError> = Ok(());
        let mut completed_entries = 0usize;
        let mut next_save = 200usize;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let mut finished_jobs = 0usize;
        let started = Instant::now();
        // 实时速度样本：(完成时刻, 该批条目数)，只保留最近 SPEED_WINDOW 内的记录。
        let mut speed_samples: VecDeque<(Instant, usize)> = VecDeque::new();
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    result = Err(AppError::Cancelled("按下暂停按钮".to_string()));
                    break;
                }
                msg = result_rx.recv() => {
                    match msg {
                        Some(Ok(outcomes)) => {
                            finished_jobs += 1;
                            let entry_count = outcomes.len();
                            for outcome in outcomes {
                                self.apply_outcome(outcome);
                            }
                            completed_entries += entry_count;
                            let now_instant = Instant::now();
                            speed_samples.push_back((now_instant, entry_count));
                            let cutoff = now_instant.checked_sub(SPEED_WINDOW);
                            while let Some(&(t, _)) = speed_samples.front() {
                                if cutoff.is_some_and(|c| t < c) {
                                    speed_samples.pop_front();
                                } else {
                                    break;
                                }
                            }
                            if let Ok(mut guard) = last_progress.lock() {
                                *guard = Instant::now();
                            }
                            if completed_entries >= next_save {
                                if let Err(err) = self.save_files() {
                                    result = Err(err);
                                    break;
                                }
                                next_save = completed_entries + 200;
                            }
                            if last_emit.elapsed() >= Duration::from_millis(100)
                                || finished_jobs == total_jobs
                            {
                                let rate = window_speed(&speed_samples, started, Instant::now());
                                self.emit_state(
                                    TaskState::Translating,
                                    Some(self.data.get_progress()),
                                    Some(rate),
                                );
                                last_emit = Instant::now();
                            }
                        }
                        Some(Err(err)) => {
                            if err.is_cancelled() {
                                result = Err(err);
                                break;
                            }
                            self.log(format!("[{now}]{}", err.message()));
                        }
                        None => break,
                    }
                }
            }
        }
        if let Some(handle) = watchdog {
            handle.abort();
        }
        for handle in &handles {
            handle.abort();
        }
        for handle in handles {
            let _ = handle.await;
        }
        self.had_request_error = ctx.request_errors.load(Ordering::SeqCst) > 0;
        if result.is_ok() {
            let rate = window_speed(&speed_samples, started, Instant::now());
            self.emit_state(
                TaskState::Translating,
                Some(self.data.get_progress()),
                Some(rate),
            );
        }
        result
    }

    /// 将单个条目的翻译结果写回数据：成功写入成功表并清除失败记录，失败写入失败表。
    fn apply_outcome(&mut self, outcome: ItemOutcome) {
        let key = outcome.key;
        match &mut self.data {
            TranslateData::Kv(d) => {
                if let OutcomeKey::Text(k) = key {
                    if outcome.ok {
                        d.successful.insert(k.clone(), outcome.translated.clone());
                        d.failed.shift_remove(&k);
                    } else {
                        d.failed.insert(k, outcome.translated.clone());
                    }
                }
            }
            TranslateData::Tpp(d) => {
                if let OutcomeKey::Text(k) = key {
                    if outcome.ok {
                        d.successful.insert(k.clone(), Some(outcome.translated.clone()));
                        d.failed.shift_remove(&k);
                    } else {
                        d.failed.insert(k, Some(outcome.translated.clone()));
                    }
                }
            }
            TranslateData::Txt(d) => {
                if let OutcomeKey::Index(k) = key {
                    if outcome.ok {
                        d.successful.insert(k, outcome.translated.clone());
                        d.failed.shift_remove(&k);
                    } else {
                        d.failed.insert(k, outcome.translated.clone());
                    }
                }
            }
            TranslateData::Srt(d) => {
                if let (OutcomeKey::Index(k), Some(entry)) = (key, outcome.entry.clone()) {
                    let mut new_entry = entry;
                    new_entry.text = outcome.translated.clone();
                    if outcome.ok {
                        d.successful.insert(k, new_entry);
                        d.failed.shift_remove(&k);
                    } else {
                        d.failed.insert(k, new_entry);
                    }
                }
            }
        }
        if outcome.ok {
            self.add_history(&outcome.source, &outcome.translated);
        }
    }

    fn save_successful_file(&self) -> Result<(), AppError> {
        self.data
            .save_successful(&self.paths, &self.job.dic_name)
    }

    fn save_failed_file(&self) -> Result<(), AppError> {
        self.data.save_failed(&self.paths, &self.job.dic_name)
    }

    fn save_files(&self) -> Result<(), AppError> {
        self.save_successful_file()?;
        self.save_failed_file()?;
        Ok(())
    }

    fn merge_data(&mut self) -> Result<(), AppError> {
        self.log(format!("[{now}]开始合并翻译文件"));
        self.emit_state(TaskState::Merging, None, None);
        merge_task(
            &self.paths,
            &self.job.dic_name,
            &self.job.file_name,
            self.job.translate_type,
        )
    }
}

/// 实时速度统计窗口：只统计最近 4 秒内完成的条目，避免累计平均随时间单调衰减。
const SPEED_WINDOW: Duration = Duration::from_secs(4);

/// 计算滑动窗口内的实时速度（条/秒）。窗口未满时按已运行时长折算，避免开头被低估。
fn window_speed(samples: &VecDeque<(Instant, usize)>, started: Instant, at: Instant) -> f64 {
    let span = at.saturating_duration_since(started).min(SPEED_WINDOW);
    let count: usize = samples.iter().map(|(_, n)| *n).sum();
    count as f64 / span.as_secs_f64().max(0.001)
}

/// 批量翻译固定指令：要求模型按编号逐条输出，解析时按编号对齐，避免换行数错位。
const BATCH_INSTRUCTION: &str =
    "请逐条翻译以下文本，严格按编号输出，每条一行，格式为：编号. 译文。不要解释，不要添加额外内容，不要修改编号。";

/// 将待翻译条目拼成编号列表（`1. 原文`），配合 [`parse_numbered_batch`] 按编号对齐译文。
fn format_numbered_input(values: &[String]) -> String {
    values
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}. {}", i + 1, s))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 识别编号行（如 `1. 译文`、`2、译文`、`3：译文`），返回 (编号, 内容)。
fn split_numbered_line(line: &str) -> Option<(usize, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i > 3 {
        return None;
    }
    let idx: usize = line[..i].parse().ok()?;
    let rest = line[i..].trim_start();
    let sep = rest.chars().next()?;
    if !matches!(sep, '.' | '、' | ')' | ':' | '：' | ']' | '】' | '-') {
        return None;
    }
    Some((idx, rest[sep.len_utf8()..].trim_start()))
}

/// 去掉“译文：”“translated:”等标签前缀，返回标签后的内容。
fn strip_translation_label(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    for label in ["译文", "翻译", "translated", "translation"] {
        if lower.starts_with(label) {
            let rest = line[label.len()..].trim_start();
            if let Some(inner) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：')) {
                return Some(inner.trim_start());
            }
        }
    }
    None
}

/// 解析批量翻译的编号输出：按编号切块，允许译文跨多行，兼容 Markdown 代码块与“译文：”标签；
/// 仅当编号恰好覆盖 1..=expected 时返回结果，否则返回 None 由上层拆批重试。
fn parse_numbered_batch(raw: &str, expected: usize) -> Option<Vec<String>> {
    if raw.trim().is_empty() || expected == 0 {
        return None;
    }
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("```"))
        .collect();
    let mut blocks: Vec<(usize, Vec<&str>)> = Vec::new();
    let mut current: Option<(usize, Vec<&str>)> = None;
    for &line in &lines {
        if let Some((idx, rest)) = split_numbered_line(line) {
            if let Some((cur_idx, cur_lines)) = current.take() {
                blocks.push((cur_idx, cur_lines));
            }
            current = Some((idx, vec![rest]));
        } else if let Some((_, cur_lines)) = current.as_mut() {
            cur_lines.push(line);
        }
    }
    if let Some((cur_idx, cur_lines)) = current.take() {
        blocks.push((cur_idx, cur_lines));
    }
    if blocks.is_empty() {
        // 模型完全没输出编号时，行数恰好匹配则按顺序兜底。
        return if lines.len() == expected {
            Some(lines.into_iter().map(str::to_string).collect())
        } else {
            None
        };
    }
    let mut results: Vec<Option<String>> = vec![None; expected];
    for (idx, block_lines) in blocks {
        if idx == 0 || idx > expected {
            continue;
        }
        let labeled = block_lines
            .iter()
            .find_map(|line| strip_translation_label(line).map(str::to_string));
        let text = match labeled {
            Some(content) if !content.trim().is_empty() => content,
            _ => block_lines
                .iter()
                .map(|line| line.trim())
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        };
        if !text.trim().is_empty() {
            results[idx - 1] = Some(text);
        }
    }
    if results.iter().all(Option::is_some) {
        Some(results.into_iter().map(|r| r.unwrap_or_default()).collect())
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TryType {
    Single,
    Mult,
    Retry,
}

// ===== 并发工作池 =====

/// 工作池任务：单条与合并批次统一调度，由 N 个 worker 并发消费。
#[derive(Debug, Clone)]
enum Job {
    /// KV / TPP：单条或合并后的多条文本（换行保护 + 结果校验）。
    TextBatch { items: Vec<TextItem> },
    /// TXT：单条或合并后的多条文本（不做换行保护）。
    TxtBatch { items: Vec<TxtItem> },
    /// SRT：每条字幕单独翻译。
    SrtSingle {
        key: usize,
        entry: SrtEntry,
        source: String,
    },
}

#[derive(Debug, Clone)]
struct TextItem {
    key: String,
    source: String,
}

#[derive(Debug, Clone)]
struct TxtItem {
    key: usize,
    source: String,
}

#[derive(Debug, Clone)]
enum OutcomeKey {
    Text(String),
    Index(usize),
}

#[derive(Debug, Clone)]
struct ItemOutcome {
    key: OutcomeKey,
    source: String,
    translated: String,
    ok: bool,
    entry: Option<SrtEntry>,
}

/// 工作池共享上下文：只读配置 + 可克隆的 HTTP 客户端，供所有并发 worker 使用。
struct WorkerContext {
    client: Arc<OpenAiClient>,
    example: Vec<ExampleDialogue>,
    template: DefaultTemplateConfig,
    verification: VerificationRule,
    cancel: CancelToken,
    tx: Sender<EngineEvent>,
    is_local: bool,
    error_count: AtomicUsize,
    request_errors: AtomicUsize,
}

impl WorkerContext {
    fn emit_log(&self, message: impl Into<String>) {
        let _ = self.tx.try_send(EngineEvent::Log(message.into()));
    }

    fn last_prompt(&self) -> String {
        self.example
            .last()
            .map(|d| d.content_str().to_string())
            .unwrap_or_default()
    }

    fn headers(&self) -> Vec<ExampleDialogue> {
        self.example[..self.example.len() - 1].to_vec()
    }

    fn history_count(&self) -> usize {
        self.template.history_count.max(0) as usize
    }

    /// 与参考项目一致：只记录前 20 条失败详情，避免限流时日志刷屏。
    fn log_failure(&self, text: &str, err: &AppError) {
        if err.message() != "模型返回空" {
            self.request_errors.fetch_add(1, Ordering::SeqCst);
        }
        let count = self.error_count.fetch_add(1, Ordering::SeqCst) + 1;
        if count <= 20 {
            let preview: String = text
                .chars()
                .take(80)
                .collect::<String>()
                .replace('\n', "\\n");
            self.emit_log(format!(
                "[{now}]失败({count}) [{}]: {} | 文本: {preview}",
                error_kind_label(classify_error_message(&err.message())),
                err.message()
            ));
        }
    }

    async fn call(
        &self,
        text: &str,
        prompt_with_text: &str,
        history: &[ExampleDialogue],
        kind: TryType,
    ) -> Result<String, AppError> {
        let headers = self.headers();
        let params = match kind {
            TryType::Single => self.template.params_single.clone(),
            TryType::Mult => {
                let mut params = self.template.params_mult.clone();
                // 编号批量输出为多行文本，空行停止符会截断后续条目，批量阶段移除 "\n\n"。
                params.stops.retain(|stop| stop != "\n\n");
                params
            }
            TryType::Retry => self.template.params_retry.clone(),
        };
        let input = format!("{prompt_with_text}{text}");
        self.client
            .translate(&params, &headers, history, &input, &self.cancel)
            .await
    }

    async fn translate_single(
        &self,
        history: &VecDeque<ExampleDialogue>,
        value: &str,
        use_history: bool,
        retry: bool,
    ) -> Result<String, AppError> {
        let escape = ["\r\n", "\n", "\t"];
        let (positions, processed) = calculate_newline_positions(value, &escape);
        let prompt = self.last_prompt();
        let kind = if retry { TryType::Retry } else { TryType::Single };
        let hist = if use_history {
            history.iter().cloned().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let result = self.call(&processed, &prompt, &hist, kind).await?;
        Ok(insert_newlines(&result, &positions))
    }

    async fn translate_raw(
        &self,
        history: &VecDeque<ExampleDialogue>,
        value: &str,
        use_history: bool,
        kind: TryType,
    ) -> Result<String, AppError> {
        let prompt = self.last_prompt();
        let hist = if use_history {
            history.iter().cloned().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        self.call(value, &prompt, &hist, kind).await
    }

    async fn translate_mult(
        &self,
        history: &VecDeque<ExampleDialogue>,
        merge_values: &[String],
    ) -> Result<Option<Vec<String>>, AppError> {
        let escape = ["\r\n", "\n", "\t"];
        let mut positions_list = Vec::with_capacity(merge_values.len());
        let mut processed = Vec::with_capacity(merge_values.len());
        for s in merge_values {
            let (pos, text) = calculate_newline_positions(s, &escape);
            positions_list.push(pos);
            processed.push(text);
        }
        let numbered = format_numbered_input(&processed);
        let prompt = format!("{BATCH_INSTRUCTION}\n");
        let hist = history.iter().cloned().collect::<Vec<_>>();
        let result = self.call(&numbered, &prompt, &hist, TryType::Mult).await?;
        let Some(parts) = parse_numbered_batch(&result, merge_values.len()) else {
            return Ok(None);
        };
        let out = parts
            .iter()
            .enumerate()
            .map(|(i, s)| insert_newlines(s, &positions_list[i]))
            .collect();
        Ok(Some(out))
    }

    /// TXT 批量：编号输入 + 编号输出解析（不做换行保护，保持原始逐行语义）。
    async fn translate_mult_raw(
        &self,
        history: &VecDeque<ExampleDialogue>,
        merge_values: &[String],
    ) -> Result<Option<Vec<String>>, AppError> {
        let numbered = format_numbered_input(merge_values);
        let prompt = format!("{BATCH_INSTRUCTION}\n");
        let hist = history.iter().cloned().collect::<Vec<_>>();
        let result = self.call(&numbered, &prompt, &hist, TryType::Mult).await?;
        Ok(parse_numbered_batch(&result, merge_values.len()))
    }

    /// 每个 worker 维护独立历史（类似参考项目的线程本地 context），避免并发上下文串扰。
    fn push_history(
        &self,
        history: &mut VecDeque<ExampleDialogue>,
        source: &str,
        translated: &str,
    ) {
        let history_count = self.history_count();
        if history_count == 0 {
            return;
        }
        if source == translated || source.trim() == translated.trim() {
            return;
        }
        while history.len() >= history_count * 2 {
            history.pop_front();
        }
        history.push_back(ExampleDialogue::new(
            "user",
            format!("这里是你需要翻译的文本：{source}"),
        ));
        history.push_back(ExampleDialogue::new("assistant", translated));
    }

    /// 结果校验：不通过时按原有策略重翻一次；返回 (最终译文, 是否通过)。
    async fn verify_with_retry(
        &self,
        history: &VecDeque<ExampleDialogue>,
        source: &str,
        translated: String,
        raw: bool,
    ) -> Result<(String, bool), AppError> {
        if translated.trim().is_empty() {
            self.log_failure(source, &AppError::known("模型返回空"));
            return Ok((source.to_string(), false));
        }
        // 代码/样式/乱码等非自然语言文本，以及短标签/专有名词：模型原样返回属预期，
        // 直接保留原文，不触发校验重试，也不记为失败。
        let unchanged = translated == source || translated.trim() == source.trim();
        let benign = is_code_or_noise(source) || should_skip_translation(source);
        if unchanged && (benign || is_short_label(source)) {
            return Ok((source.to_string(), true));
        }
        if let Err(error) = self.verification.check(source, &translated) {
            if benign {
                return Ok((source.to_string(), true));
            }
            self.emit_log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
            self.emit_log(format!("[{now}]{error}，正在尝试重新翻译..."));
            let retry_result = if raw {
                // TXT / SRT 重试保持使用历史与不保护换行的原始请求方式。
                self.translate_raw(history, source, true, TryType::Retry).await
            } else {
                // KV / TPP 重试不带历史。
                self.translate_single(history, source, false, true).await
            };
            match retry_result {
                Ok(re) => {
                    if re.trim().is_empty() {
                        self.log_failure(source, &AppError::known("模型返回空"));
                        return Ok((source.to_string(), false));
                    }
                    match self.verification.check(source, &re) {
                        Ok(()) => return Ok((re, true)),
                        Err(err2) => {
                            self.emit_log(format!("\r\n{source}\r\n    ⬇\r\n{re}"));
                            self.emit_log(format!(
                                "[{now}]{err2},重试翻译仍未达标，记录到错误列表。"
                            ));
                            return Ok((re, false));
                        }
                    }
                }
                Err(err) if err.is_cancelled() => return Err(err),
                Err(err) => {
                    self.log_failure(source, &err);
                    return Ok((translated, false));
                }
            }
        }
        Ok((translated, true))
    }

    async fn execute(
        &self,
        job: Job,
        history: &mut VecDeque<ExampleDialogue>,
    ) -> Result<Vec<ItemOutcome>, AppError> {
        match job {
            Job::TextBatch { items } => self.execute_text_batch(items, history).await,
            Job::TxtBatch { items } => self.execute_txt_batch(items, history).await,
            Job::SrtSingle { key, entry, source } => {
                self.execute_srt_single(key, entry, source, history).await
            }
        }
    }

    /// KV / TPP：单条直接翻译，多条合并为一次请求；批量失败或换行数不匹配时先重试再二分拆批。
    async fn execute_text_batch(
        &self,
        items: Vec<TextItem>,
        history: &mut VecDeque<ExampleDialogue>,
    ) -> Result<Vec<ItemOutcome>, AppError> {
        let sources: Vec<String> = items.iter().map(|i| i.source.clone()).collect();
        let mut translated_list: Vec<Option<String>> = vec![None; items.len()];
        self.fill_text_batch(&sources, &mut translated_list, history)
            .await?;

        let mut outcomes = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let source = sources[i].clone();
            let (translated, ok) = match translated_list[i].take() {
                Some(text) => self.verify_with_retry(history, &source, text, false).await?,
                None => (source.clone(), false),
            };
            if ok {
                self.push_history(history, &source, &translated);
                self.emit_log(format!("\r\n{}\r\n    ⬇\r\n{translated}", item.key));
            }
            outcomes.push(ItemOutcome {
                key: OutcomeKey::Text(item.key),
                source,
                translated,
                ok,
                entry: None,
            });
        }
        Ok(outcomes)
    }

    /// 合并请求填充译文：编号输出解析失败或请求出错时二分拆批重试，
    /// 避免大批次整批降级为逐条请求导致请求数暴增。
    async fn fill_text_batch(
        &self,
        sources: &[String],
        out: &mut [Option<String>],
        history: &VecDeque<ExampleDialogue>,
    ) -> Result<(), AppError> {
        if sources.is_empty() {
            return Ok(());
        }
        if sources.len() == 1 {
            match self.translate_single(history, &sources[0], true, false).await {
                Ok(text) => out[0] = Some(text),
                Err(err) if err.is_cancelled() => return Err(err),
                Err(err) => self.log_failure(&sources[0], &err),
            }
            return Ok(());
        }
        match self.translate_mult(history, sources).await {
            Ok(Some(results)) => {
                for (slot, text) in out.iter_mut().zip(results.into_iter()) {
                    *slot = Some(text);
                }
                return Ok(());
            }
            Ok(None) => {
                self.emit_log(format!("[{now}]批量翻译编号解析失败，拆分为两批重试。"));
            }
            Err(err) if err.is_cancelled() => return Err(err),
            Err(err) => {
                self.log_failure(&sources[0], &err);
                // 授权错误重试无意义，整批判失败；其余错误拆批重试。
                if classify_error_message(&err.message()) == ErrorKind::Auth {
                    return Ok(());
                }
            }
        }
        let mid = sources.len() / 2;
        let (left, right) = sources.split_at(mid);
        let (left_out, right_out) = out.split_at_mut(mid);
        Box::pin(self.fill_text_batch(left, left_out, history)).await?;
        Box::pin(self.fill_text_batch(right, right_out, history)).await?;
        Ok(())
    }

    /// TXT：按编号合并请求，解析失败或请求出错时二分拆批重试。
    async fn execute_txt_batch(
        &self,
        items: Vec<TxtItem>,
        history: &mut VecDeque<ExampleDialogue>,
    ) -> Result<Vec<ItemOutcome>, AppError> {
        let sources: Vec<String> = items.iter().map(|i| i.source.clone()).collect();
        let mut translated_list: Vec<Option<String>> = vec![None; items.len()];
        self.fill_txt_batch(&sources, &mut translated_list, history)
            .await?;

        let mut outcomes = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let source = sources[i].clone();
            let (translated, ok) = match translated_list[i].take() {
                Some(text) => self.verify_with_retry(history, &source, text, true).await?,
                None => (source.clone(), false),
            };
            if ok {
                self.push_history(history, &source, &translated);
                self.emit_log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
            }
            outcomes.push(ItemOutcome {
                key: OutcomeKey::Index(item.key),
                source,
                translated,
                ok,
                entry: None,
            });
        }
        Ok(outcomes)
    }

    /// TXT 合并请求填充译文：编号输出解析失败或请求出错时二分拆批重试。
    async fn fill_txt_batch(
        &self,
        sources: &[String],
        out: &mut [Option<String>],
        history: &VecDeque<ExampleDialogue>,
    ) -> Result<(), AppError> {
        if sources.is_empty() {
            return Ok(());
        }
        if sources.len() == 1 {
            match self.translate_raw(history, &sources[0], true, TryType::Single).await {
                Ok(text) => out[0] = Some(text),
                Err(err) if err.is_cancelled() => return Err(err),
                Err(err) => self.log_failure(&sources[0], &err),
            }
            return Ok(());
        }
        match self.translate_mult_raw(history, sources).await {
            Ok(Some(parts)) => {
                for (slot, text) in out.iter_mut().zip(parts.into_iter()) {
                    *slot = Some(text);
                }
                return Ok(());
            }
            Ok(None) => {
                self.emit_log(format!("[{now}]批量翻译编号解析失败，拆分为两批重试。"));
            }
            Err(err) if err.is_cancelled() => return Err(err),
            Err(err) => {
                self.log_failure(&sources[0], &err);
                if classify_error_message(&err.message()) == ErrorKind::Auth {
                    return Ok(());
                }
            }
        }
        let mid = sources.len() / 2;
        let (left, right) = sources.split_at(mid);
        let (left_out, right_out) = out.split_at_mut(mid);
        Box::pin(self.fill_txt_batch(left, left_out, history)).await?;
        Box::pin(self.fill_txt_batch(right, right_out, history)).await?;
        Ok(())
    }

    /// SRT：每条字幕单独请求，校验不通过时按原策略重翻一次。
    async fn execute_srt_single(
        &self,
        key: usize,
        entry: SrtEntry,
        source: String,
        history: &mut VecDeque<ExampleDialogue>,
    ) -> Result<Vec<ItemOutcome>, AppError> {
        let initial = match self.translate_raw(history, &source, true, TryType::Single).await {
            Ok(text) => Some(text),
            Err(err) if err.is_cancelled() => return Err(err),
            Err(err) => {
                self.log_failure(&source, &err);
                None
            }
        };
        let (translated, ok) = match initial {
            Some(text) => self.verify_with_retry(history, &source, text, true).await?,
            None => (source.clone(), false),
        };
        if ok {
            self.push_history(history, &source, &translated);
            self.emit_log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
        }
        Ok(vec![ItemOutcome {
            key: OutcomeKey::Index(key),
            source,
            translated,
            ok,
            entry: Some(entry),
        }])
    }
}

fn apply_replaces(replaces: &IndexMap<String, String>, mut value: String) -> String {
    for (k, v) in replaces {
        if !k.is_empty() {
            value = value.replace(k, v);
        }
    }
    value
}

/// 心跳监控：长时间无进度时给出提示（对应参考项目的 watchdog）。
fn spawn_watchdog(
    ctx: Arc<WorkerContext>,
    last_progress: Arc<Mutex<Instant>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let cancel = ctx.cancel.clone();
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
            if ctx.cancel.is_cancelled() {
                break;
            }
            let elapsed = last_progress
                .lock()
                .map(|t| t.elapsed())
                .unwrap_or_default();
            if elapsed > Duration::from_secs(60) {
                if ctx.is_local {
                    ctx.emit_log(format!(
                        "[{now}]警告：已 {}秒无新进度，本地模型响应慢或GPU占用高，正在继续处理...",
                        elapsed.as_secs()
                    ));
                } else {
                    ctx.emit_log(format!(
                        "[{now}]警告：已 {}秒无新进度，可能API限流或响应慢，正在重试中...",
                        elapsed.as_secs()
                    ));
                }
                if let Ok(mut guard) = last_progress.lock() {
                    *guard = Instant::now();
                }
            }
        }
    })
}

// ===== 错误分类与退避（参考项目 _classify_error / 指数退避） =====

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    Auth,
    RateLimit,
    Timeout,
    Other,
}

fn error_kind_label(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Auth => "auth",
        ErrorKind::RateLimit => "rate_limit",
        ErrorKind::Timeout => "timeout",
        ErrorKind::Other => "other",
    }
}

/// 按错误消息分类：授权错误不重试，限流与超时使用更长退避。
fn classify_error_message(message: &str) -> ErrorKind {
    let lower = message.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| lower.contains(k));
    if has(&[
        "401",
        "403",
        "unauthorized",
        "forbidden",
        "invalid key",
        "api key",
        "密钥",
        "授权",
    ]) {
        return ErrorKind::Auth;
    }
    if has(&[
        "429",
        "rate limit",
        "too many requests",
        "quota",
        "限流",
        "频率",
        "too many",
        "service unavailable",
        "503",
        "temporarily unavailable",
    ]) {
        return ErrorKind::RateLimit;
    }
    if has(&[
        "timeout",
        "timed out",
        "超时",
        "connection reset",
        "connection refused",
        "网络",
    ]) {
        return ErrorKind::Timeout;
    }
    ErrorKind::Other
}

fn classify_status(status: u16, body: &str) -> ErrorKind {
    if matches!(status, 401 | 403) {
        return ErrorKind::Auth;
    }
    if matches!(status, 429 | 503) {
        return ErrorKind::RateLimit;
    }
    if matches!(status, 408 | 504) {
        return ErrorKind::Timeout;
    }
    classify_error_message(body)
}

fn status_hint(status: u16) -> &'static str {
    match status {
        401 => "API Key无效或已过期",
        402 => "账户余额不足或欠费，请充值",
        403 => "无权限访问（403）",
        404 => "Base URL或模型名称错误",
        429 => "请求过于频繁，已被限流，请降低并发数",
        500 => "服务器内部错误，请稍后重试",
        502 => "网关错误，请稍后重试",
        503 => "服务不可用，请稍后重试",
        _ => "",
    }
}

/// 退避时间：2^attempt * (0.5 + 随机抖动)，限流额外加倍再加 1 秒，超时至少 3 秒；
/// 本地模型无限流压力，固定快速重试。
fn retry_backoff(attempt: usize, kind: ErrorKind, is_local: bool) -> Duration {
    if is_local {
        return Duration::from_millis(100);
    }
    let base = (1u64 << attempt.min(6)) as f64;
    let jitter = 0.5 + retry_jitter();
    let mut secs = base * jitter;
    match kind {
        ErrorKind::RateLimit => {
            secs = secs * 2.0 + 1.0;
        }
        ErrorKind::Timeout => {
            secs = secs.max(3.0);
        }
        _ => {}
    }
    Duration::from_secs_f64(secs)
}

fn retry_jitter() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = SEED.fetch_add(1, Ordering::Relaxed) ^ nanos;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    let value = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    (value >> 11) as f64 / (1u64 << 53) as f64
}

// ===== OpenAI 兼容客户端 =====

#[derive(Clone)]
struct OpenAiClient {
    client: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    extended_params: String,
    /// 根据模型与接口地址自动识别的关闭思考字段（未开启或无法识别时为空）。
    thinking_fields: serde_json::Map<String, serde_json::Value>,
    /// 服务端返回 400 拒绝思考参数后置位，后续请求不再注入。
    thinking_rejected: Arc<AtomicBool>,
    /// 本地 llama-server：无限流压力，失败后快速重试。
    is_local: bool,
    log_tx: Sender<EngineEvent>,
}

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    messages: Vec<ChatMessage<'a>>,
    model: &'a str,
    max_tokens: u32,
    top_p: f64,
    temperature: f64,
    frequency_penalty: f64,
    presence_penalty: f64,
    stop: &'a [String],
}

/// 判断接口地址是否属于本地或自建服务（回环地址或局域网私有网段）。
fn is_self_hosted_base(base_url: &str) -> bool {
    let base = base_url.to_ascii_lowercase();
    if base.contains("localhost")
        || base.contains("127.0.0.1")
        || base.contains("0.0.0.0")
        || base.contains("[::1]")
    {
        return true;
    }
    if base.contains("://192.168.") || base.contains("://10.") {
        return true;
    }
    (16..=31).any(|n| base.contains(&format!("://172.{n}.")))
}

/// 按模型名与接口地址识别厂商，返回需要注入的「关闭思考」请求字段。
/// 识别不到厂商时返回空（不发送未知字段，避免严格服务端直接返回 400）。
fn build_thinking_fields(
    model: &str,
    base_url: &str,
) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::{Map, Value, json};

    let model = model.to_ascii_lowercase();
    let base = base_url.to_ascii_lowercase();
    let mut fields = Map::new();

    // 强制思考模型：参数关不掉，直接不发送，避免无效参数或报错。
    let forced_thinking = model.contains("reasoner")
        || model.ends_with("-r1")
        || model.contains("-r1-")
        || model.contains("k2-thinking")
        || model.contains("glm-5.3")
        || model.contains("glm-5.4");
    if forced_thinking {
        return fields;
    }

    // 阿里云百炼 / 魔搭等网关：统一使用 enable_thinking（覆盖 Qwen、DeepSeek、Kimi、GLM）。
    if base.contains("dashscope")
        || base.contains("bailian")
        || base.contains("modelscope")
        || base.contains("aliyuncs.com")
    {
        fields.insert("enable_thinking".to_string(), Value::Bool(false));
        return fields;
    }

    // OpenRouter 等聚合网关：统一使用 reasoning.enabled=false。
    if base.contains("openrouter") {
        fields.insert("reasoning".to_string(), json!({ "enabled": false }));
        return fields;
    }

    // 本地 / 自建服务（llama.cpp、vLLM、SGLang、LocalAI 等）：
    // chat_template_kwargs 为主，reasoning_effort=none 兼容新版 llama.cpp 与 vLLM。
    if is_self_hosted_base(&base) || model == "local" {
        fields.insert(
            "chat_template_kwargs".to_string(),
            json!({ "enable_thinking": false }),
        );
        fields.insert("reasoning_effort".to_string(), Value::String("none".to_string()));
        return fields;
    }

    let is_qwen = model.contains("qwen");
    let is_glm = model.contains("glm") || base.contains("bigmodel.cn") || base.contains("z.ai");
    let is_deepseek = model.contains("deepseek") || base.contains("deepseek");
    let is_kimi = model.contains("kimi")
        || model.contains("moonshot")
        || base.contains("moonshot")
        || base.contains("kimi.com");
    let is_minimax = model.contains("minimax") || base.contains("minimax");

    if is_qwen {
        fields.insert("enable_thinking".to_string(), Value::Bool(false));
    } else if is_glm || is_deepseek || is_kimi || is_minimax {
        // 智谱 GLM、DeepSeek、Kimi 官方、MiniMax 均使用 thinking.type=disabled。
        fields.insert("thinking".to_string(), json!({ "type": "disabled" }));
    }
    fields
}

/// 将思考参数字段合并进请求体：对象字段做浅合并，保留扩展参数里已有的其他键。
fn merge_thinking_fields(
    object: &mut serde_json::Map<String, serde_json::Value>,
    fields: &serde_json::Map<String, serde_json::Value>,
) {
    for (key, value) in fields {
        match (object.get_mut(key), value) {
            (
                Some(serde_json::Value::Object(existing)),
                serde_json::Value::Object(incoming),
            ) => {
                for (k, v) in incoming {
                    existing.insert(k.clone(), v.clone());
                }
            }
            _ => {
                object.insert(key.clone(), value.clone());
            }
        }
    }
}

/// 判断 HTTP 400 响应是否是因为服务端不识别注入的关闭思考参数。
fn is_thinking_param_rejection(
    status: u16,
    body: &str,
    injected: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    if status != 400 || injected.is_empty() {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    let mentions_injected = injected
        .keys()
        .any(|k| lower.contains(&k.to_ascii_lowercase()));
    let mentions_thinking_field = [
        "enable_thinking",
        "chat_template_kwargs",
        "reasoning_effort",
        "thinking",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if mentions_injected || mentions_thinking_field {
        return true;
    }
    let mentions_unknown = lower.contains("unknown")
        || lower.contains("unrecognized")
        || lower.contains("unsupported")
        || lower.contains("unexpected")
        || lower.contains("not allowed")
        || lower.contains("invalid");
    let mentions_param = lower.contains("param")
        || lower.contains("argument")
        || lower.contains("field")
        || lower.contains("key");
    mentions_unknown && mentions_param
}

/// 剥离模型输出中的 `<think>...</think>` 思考块（大小写不敏感，兼容未闭合或缺少开标签的情况）。
fn strip_think_blocks(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    const OPEN: &str = "<think";
    const CLOSE: &str = "</think>";
    if !lower.contains(OPEN) {
        // 个别模板只输出思考内容后直接闭合（缺少开标签），取最后一个闭合标签之后的内容。
        if let Some(pos) = lower.rfind(CLOSE) {
            return input[pos + CLOSE.len()..].to_string();
        }
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < input.len() {
        let Some(rel_start) = lower[cursor..].find(OPEN) else {
            out.push_str(&input[cursor..]);
            break;
        };
        let start = cursor + rel_start;
        // 只把 `<think>` 或 `<think ...>` 当作思考标签，避免误伤 `<thinking>` 之类的普通文本。
        let after = lower[start + OPEN.len()..].chars().next();
        let is_tag = matches!(after, Some('>')) || after.is_some_and(|c| c.is_ascii_whitespace());
        if !is_tag {
            out.push_str(&input[cursor..start + OPEN.len()]);
            cursor = start + OPEN.len();
            continue;
        }
        out.push_str(&input[cursor..start]);
        let Some(rel_tag_end) = lower[start..].find('>') else {
            out.push_str(&input[start..]);
            break;
        };
        let tag_end = start + rel_tag_end + 1;
        match lower[tag_end..].find(CLOSE) {
            Some(rel_close) => {
                cursor = tag_end + rel_close + CLOSE.len();
            }
            None => {
                // 思考块未闭合（如输出被截断），丢弃剩余内容。
                cursor = input.len();
            }
        }
    }
    out
}

impl OpenAiClient {
    fn new(
        base_url: &str,
        api_key: &str,
        model: &str,
        extended_params: &str,
        disable_thinking: bool,
        is_local: bool,
        log_tx: Sender<EngineEvent>,
    ) -> Result<Self, AppError> {
        let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(600))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| AppError::known(format!("创建HTTP客户端失败: {e}")))?;
        let thinking_fields = if disable_thinking {
            build_thinking_fields(model, base_url)
        } else {
            serde_json::Map::new()
        };
        Ok(Self {
            client,
            url,
            api_key: api_key.to_string(),
            model: model.to_string(),
            extended_params: extended_params.to_string(),
            thinking_fields,
            thinking_rejected: Arc::new(AtomicBool::new(false)),
            is_local,
            log_tx,
        })
    }

    async fn translate(
        &self,
        params: &TranslateParams,
        headers: &[ExampleDialogue],
        histories: &[ExampleDialogue],
        input_text: &str,
        cancel: &CancelToken,
    ) -> Result<String, AppError> {
        let mut messages: Vec<ChatMessage> = Vec::new();
        for d in headers.iter().chain(histories.iter()) {
            messages.push(ChatMessage {
                role: d.role_str(),
                content: d.content_str(),
            });
        }
        messages.push(ChatMessage {
            role: "user",
            content: input_text,
        });

        let request = ChatRequest {
            messages,
            model: &self.model,
            max_tokens: params.max_tokens,
            top_p: params.top_p,
            temperature: params.temperature,
            frequency_penalty: params.frequency_penalty,
            presence_penalty: params.presence_penalty,
            stop: &params.stops,
        };
        let mut base_object = match serde_json::to_value(&request)
            .map_err(|e| AppError::known(format!("构造请求失败: {e}")))?
        {
            serde_json::Value::Object(map) => map,
            _ => return Err(AppError::known("构造请求失败: 请求不是JSON对象")),
        };
        let extra = self.extended_params.trim().trim_start_matches(',').trim();
        let mut extra_parsed = extra.is_empty();
        if !extra.is_empty() {
            if let Ok(serde_json::Value::Object(extra_map)) =
                serde_json::from_str::<serde_json::Value>(&format!("{{{extra}}}"))
            {
                for (key, value) in extra_map {
                    base_object.insert(key, value);
                }
                extra_parsed = true;
            }
        }
        // 组装单次请求体：按需合并关闭思考字段；扩展参数不是合法 JSON 时退回原始文本拼接。
        let build_body = |object: &serde_json::Map<String, serde_json::Value>| {
            let mut body = serde_json::to_string(&serde_json::Value::Object(object.clone()))
                .map_err(|e| AppError::known(format!("构造请求失败: {e}")))?;
            if !extra_parsed && body.ends_with('}') {
                body.pop();
                body.push(',');
                body.push_str(extra);
                body.push('}');
            }
            Ok::<String, AppError>(body)
        };
        let mut apply_thinking = !self.thinking_fields.is_empty()
            && !self.thinking_rejected.load(Ordering::SeqCst);

        // 与参考项目一致：最多重试 3 次（共 4 次尝试），按错误类型决定退避时间，
        // 授权错误不重试；本地模型快速重试。
        const MAX_RETRY: usize = 3;
        let mut last_error: String;
        let mut attempt = 0usize;
        loop {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled("按下暂停按钮".to_string()));
            }
            let mut object = base_object.clone();
            if apply_thinking {
                merge_thinking_fields(&mut object, &self.thinking_fields);
            }
            let body = build_body(&object)?;
            let mut builder = self
                .client
                .post(&self.url)
                .header("Content-Type", "application/json")
                .body(body);
            if !self.api_key.is_empty() {
                builder = builder.header("Authorization", format!("Bearer {}", self.api_key));
            }

            let send_result = {
                let send = builder.send();
                tokio::pin!(send);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(AppError::Cancelled("按下暂停按钮".to_string())),
                    res = &mut send => res,
                }
            };

            let response = match send_result {
                Ok(resp) => resp,
                Err(err) => {
                    let kind = if err.is_timeout() {
                        ErrorKind::Timeout
                    } else {
                        classify_error_message(&err.to_string())
                    };
                    if err.is_timeout() {
                        self.log_line("接收数据超时！").await;
                        last_error = "错误:多次接收数据超时！".to_string();
                    } else {
                        self.log_line(&err.to_string()).await;
                        last_error = "错误:多次连接服务失败！".to_string();
                    }
                    if attempt >= MAX_RETRY {
                        return Err(AppError::known(last_error));
                    }
                    sleep_cancellable(cancel, retry_backoff(attempt, kind, self.is_local)).await?;
                    attempt += 1;
                    continue;
                }
            };

            let status = response.status();
            let text_result = {
                let text = response.text();
                tokio::pin!(text);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(AppError::Cancelled("按下暂停按钮".to_string())),
                    res = &mut text => res,
                }
            };
            let json_result = match text_result {
                Ok(t) => t,
                Err(err) => {
                    self.log_line(&err.to_string()).await;
                    last_error = "错误:多次连接服务失败！".to_string();
                    if attempt >= MAX_RETRY {
                        return Err(AppError::known(last_error));
                    }
                    sleep_cancellable(
                        cancel,
                        retry_backoff(attempt, ErrorKind::Timeout, self.is_local),
                    )
                    .await?;
                    attempt += 1;
                    continue;
                }
            };

            if status.is_success() {
                match serde_json::from_str::<serde_json::Value>(&json_result) {
                    Ok(value) => {
                        // 即使服务端忽略了关闭思考参数，也剥离译文里可能残留的 <think> 块。
                        let raw_content = value["choices"][0]["message"]["content"]
                            .as_str()
                            .unwrap_or("");
                        let content = strip_think_blocks(raw_content).trim().to_string();
                        return Ok(content);
                    }
                    Err(_) => {
                        self.log_line(&format!("解析返回数据失败,返回数据为:{json_result}"))
                            .await;
                        last_error = "错误:多次解析返回数据失败！".to_string();
                        if attempt >= MAX_RETRY {
                            return Err(AppError::known(last_error));
                        }
                        sleep_cancellable(
                            cancel,
                            retry_backoff(attempt, ErrorKind::Other, self.is_local),
                        )
                        .await?;
                        attempt += 1;
                        continue;
                    }
                }
            }

            let body_text = if json_result.trim().is_empty() {
                "NULL".to_string()
            } else {
                json_result
            };
            self.log_line(&format!(
                "服务回复状态错误[{}],返回数据为:{}",
                status.as_u16(),
                body_text
            ))
            .await;
            let code = status.as_u16();
            // 服务端 400 且疑似拒绝注入的思考参数：移除参数后立即重试（不消耗重试次数），
            // 并记住该服务不接受这些字段，后续请求不再发送。
            if apply_thinking
                && is_thinking_param_rejection(code, &body_text, &self.thinking_fields)
            {
                apply_thinking = false;
                self.thinking_rejected.store(true, Ordering::SeqCst);
                self.log_line(&format!(
                    "服务端不支持关闭思考参数，已自动移除并重试（HTTP {code}）"
                ))
                .await;
                continue;
            }
            let kind = classify_status(code, &body_text);
            let hint = status_hint(code);
            if kind == ErrorKind::Auth {
                return Err(AppError::known(if hint.is_empty() {
                    format!("错误:HTTP {code}")
                } else {
                    format!("{hint}（HTTP {code}）")
                }));
            }
            last_error = if hint.is_empty() {
                format!("错误:多次回复状态错误！HTTP {code}")
            } else {
                format!("错误:多次回复状态错误！{hint}（HTTP {code}）")
            };
            if attempt >= MAX_RETRY {
                return Err(AppError::known(last_error));
            }
            sleep_cancellable(cancel, retry_backoff(attempt, kind, self.is_local)).await?;
            attempt += 1;
        }
    }

    async fn log_line(&self, message: &str) {
        let _ = self
            .log_tx
            .try_send(EngineEvent::Log(message.to_string()));
    }
}

async fn sleep_cancellable(cancel: &CancelToken, duration: Duration) -> Result<(), AppError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AppError::Cancelled("按下暂停按钮".to_string())),
        _ = tokio::time::sleep(duration) => Ok(()),
    }
}

/// 供 format! 直接内联的时间戳（`{now}`），与原版日志时间格式一致。
struct NowDisplay;

impl std::fmt::Display for NowDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", chrono::Local::now().format("%Y/%m/%d %H:%M:%S"))
    }
}

#[allow(non_upper_case_globals)]
const now: NowDisplay = NowDisplay;

fn find_free_port() -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

fn find_llama_server(base: &Path) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["llama-server.exe", "llama-server"]
    } else {
        &["llama-server"]
    };
    for name in names {
        let direct = base.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        let sub = base.join("llama").join(name);
        if sub.is_file() {
            return Some(sub);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn tail_file(path: &Path, max_chars: usize) -> String {
    let content = std::fs::read_to_string(path).unwrap_or_default();
    let chars: Vec<char> = content.chars().collect();
    let start = chars.len().saturating_sub(max_chars);
    chars[start..].iter().collect::<String>().trim().to_string()
}

/// 读取模板配置并加载任务所需的规则与示例对话（供界面启动任务时调用）。
pub struct LoadedTemplate {
    pub config: DefaultTemplateConfig,
    pub example: Vec<ExampleDialogue>,
    pub replaces: IndexMap<String, String>,
    pub clean_rule: CleanRule,
    pub verification_rule: VerificationRule,
}

pub fn load_template_bundle(
    paths: &AppPaths,
    config_name: &str,
) -> Result<LoadedTemplate, AppError> {
    let config_path = paths.template_config_file(config_name);
    if !config_path.exists() {
        return Err(AppError::file_load(format!(
            "翻译配置文件[{config_name}]不存在，请确认配置文件是否已被删除"
        )));
    }
    let mut config: DefaultTemplateConfig = load_json(&config_path)?;
    config.clamp();
    let template_dic = config
        .template_dic
        .clone()
        .ok_or_else(|| AppError::known("请先配置模板文件夹"))?;
    if !paths.template_dic_dir(&template_dic).is_dir() {
        return Err(AppError::dic_not_found(format!(
            "模板文件夹{template_dic}不存在，请确认模板文件夹是否已被删除"
        )));
    }
    let prompt_name = config
        .prompt_template
        .clone()
        .ok_or_else(|| AppError::known("请先配置提示词模板"))?;
    let prompt_path = paths.template_file(&template_dic, crate::model::TemplateType::Prompt, &prompt_name);
    if !prompt_path.exists() {
        return Err(AppError::file_load(format!(
            "提示词模板[{prompt_name}]不存在，请确认文件是否已被删除"
        )));
    }
    let example: Vec<ExampleDialogue> = load_json(&prompt_path)?;

    let verify_name = config
        .verification_template
        .clone()
        .ok_or_else(|| AppError::known("请先配置校验规则模板"))?;
    let verify_path =
        paths.template_file(&template_dic, crate::model::TemplateType::Verification, &verify_name);
    if !verify_path.exists() {
        return Err(AppError::file_load(format!(
            "校验规则模板[{verify_name}]不存在，请确认文件是否已被删除"
        )));
    }
    let verification_rule = VerificationRule::load(&verify_path)?;

    let replace_name = config
        .replace_template
        .clone()
        .ok_or_else(|| AppError::known("请先配置替换词模板"))?;
    let replace_path =
        paths.template_file(&template_dic, crate::model::TemplateType::Replace, &replace_name);
    if !replace_path.exists() {
        return Err(AppError::file_load(format!(
            "替换词模板[{replace_name}]不存在，请确认文件是否已被删除"
        )));
    }
    let replaces: IndexMap<String, String> = load_json(&replace_path)?;

    let clean_name = config
        .clean_template
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::known("请先配置好清理规则模板"))?;
    let clean_path = paths.template_file(&template_dic, crate::model::TemplateType::Clean, &clean_name);
    if !clean_path.exists() {
        return Err(AppError::file_load(format!(
            "清理模板文件[{clean_name}]不存在，请确认配置文件是否已被删除"
        )));
    }
    let clean_rule = CleanRule::load(&clean_path)?;

    Ok(LoadedTemplate {
        config,
        example,
        replaces,
        clean_rule,
        verification_rule,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_numbered_batch_handles_common_formats() {
        // 标准编号输出
        let raw = "1. 你好\n2. 再见\n3. 谢谢";
        assert_eq!(
            parse_numbered_batch(raw, 3),
            Some(vec!["你好".into(), "再见".into(), "谢谢".into()])
        );
        // 带 Markdown 代码块与“译文：”标签
        let raw = "```\n1. 译文：你好\n2. 翻译：再见\n```";
        assert_eq!(
            parse_numbered_batch(raw, 2),
            Some(vec!["你好".into(), "再见".into()])
        );
        // 多行译文归入同一编号块
        let raw = "1. 第一行\n第二行\n2. 第二条";
        assert_eq!(
            parse_numbered_batch(raw, 2),
            Some(vec!["第一行\n第二行".into(), "第二条".into()])
        );
        // 不同分隔符（、）:：]】-）
        let raw = "1、甲\n2：乙\n3) 丙";
        assert_eq!(
            parse_numbered_batch(raw, 3),
            Some(vec!["甲".into(), "乙".into(), "丙".into()])
        );
        // 多余编号条目只取前 N 条
        let raw = "1. 甲\n2. 乙\n3. 丙\n4. 丁";
        assert_eq!(
            parse_numbered_batch(raw, 2),
            Some(vec!["甲".into(), "乙".into()])
        );
    }

    #[test]
    fn parse_numbered_batch_rejects_incomplete_or_misaligned_output() {
        // 缺少编号
        assert_eq!(parse_numbered_batch("1. 甲\n3. 丙", 3), None);
        // 编号不连续
        assert_eq!(parse_numbered_batch("1. 甲\n2. 乙", 3), None);
        // 重复编号覆盖后仍有缺口
        assert_eq!(parse_numbered_batch("1. 甲\n1. 甲二\n3. 丙", 3), None);
        // 没有编号且行数不匹配
        assert_eq!(parse_numbered_batch("甲\n乙", 3), None);
        // 空输出
        assert_eq!(parse_numbered_batch("", 2), None);
        // 没有编号但行数恰好匹配时按顺序兜底
        assert_eq!(
            parse_numbered_batch("甲\n乙", 2),
            Some(vec!["甲".into(), "乙".into()])
        );
    }

    #[test]
    fn format_numbered_input_adds_sequential_numbers() {
        let values = vec!["Hello".to_string(), "World".to_string()];
        assert_eq!(format_numbered_input(&values), "1. Hello\n2. World");
    }

    #[test]
    fn build_thinking_fields_matches_vendor_rules() {
        // Qwen 云端 → enable_thinking=false
        let f = build_thinking_fields("qwen3-8b", "https://api.example.com/v1");
        assert_eq!(f.get("enable_thinking"), Some(&serde_json::json!(false)));
        assert_eq!(f.len(), 1);

        // GLM / DeepSeek / Kimi / MiniMax 官方 → thinking.type=disabled
        for (model, base) in [
            ("glm-4.7", "https://open.bigmodel.cn/api/paas/v4"),
            ("deepseek-v4-flash", "https://api.deepseek.com/v1"),
            ("kimi-k2.6", "https://api.moonshot.cn/v1"),
            ("minimax-m2", "https://api.minimax.chat/v1"),
        ] {
            let f = build_thinking_fields(model, base);
            assert_eq!(
                f.get("thinking"),
                Some(&serde_json::json!({"type": "disabled"})),
                "{model}"
            );
            assert_eq!(f.len(), 1, "{model}");
        }

        // 阿里云百炼网关统一用 enable_thinking
        let f = build_thinking_fields(
            "deepseek-v4-flash",
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
        );
        assert_eq!(f.get("enable_thinking"), Some(&serde_json::json!(false)));

        // 本地 / 自建服务 → chat_template_kwargs + reasoning_effort=none
        let f = build_thinking_fields("qwen3-8b", "http://127.0.0.1:8000/v1");
        assert_eq!(
            f.get("chat_template_kwargs"),
            Some(&serde_json::json!({"enable_thinking": false}))
        );
        assert_eq!(f.get("reasoning_effort"), Some(&serde_json::json!("none")));
        assert!(f.get("enable_thinking").is_none());
        // 局域网自建 llama.cpp 也按自建处理
        let f = build_thinking_fields("hy-mt3-1.8b", "http://192.168.1.6:5000/v1");
        assert_eq!(f.get("reasoning_effort"), Some(&serde_json::json!("none")));

        // OpenRouter 聚合网关 → reasoning.enabled=false
        let f = build_thinking_fields("qwen/qwen3-235b", "https://openrouter.ai/api/v1");
        assert_eq!(
            f.get("reasoning"),
            Some(&serde_json::json!({"enabled": false}))
        );

        // 未知厂商不发送任何字段，避免严格服务端 400
        assert!(build_thinking_fields("gpt-4o-mini", "https://api.openai.com/v1").is_empty());

        // 强制思考模型跳过
        assert!(build_thinking_fields("deepseek-reasoner", "https://api.deepseek.com/v1").is_empty());
        assert!(build_thinking_fields("deepseek-r1", "https://api.deepseek.com/v1").is_empty());
        assert!(build_thinking_fields("kimi-k2-thinking", "https://api.moonshot.cn/v1").is_empty());
        assert!(
            build_thinking_fields("glm-5.3", "https://open.bigmodel.cn/api/paas/v4").is_empty()
        );
    }

    #[test]
    fn merge_thinking_fields_keeps_existing_kwargs() {
        let mut object = serde_json::Map::new();
        object.insert(
            "chat_template_kwargs".into(),
            serde_json::json!({"foo": true}),
        );
        object.insert("top_k".into(), serde_json::json!(20));
        let fields = build_thinking_fields("qwen3", "http://127.0.0.1:8000/v1");
        merge_thinking_fields(&mut object, &fields);
        assert_eq!(
            object["chat_template_kwargs"],
            serde_json::json!({"foo": true, "enable_thinking": false})
        );
        assert_eq!(object["reasoning_effort"], serde_json::json!("none"));
        assert_eq!(object["top_k"], serde_json::json!(20));
    }

    #[test]
    fn thinking_param_rejection_detects_400_unknown_fields() {
        let fields = build_thinking_fields("qwen3", "http://127.0.0.1:8000/v1");
        assert!(is_thinking_param_rejection(
            400,
            r#"{"error":{"message":"Unrecognized request argument supplied: chat_template_kwargs"}}"#,
            &fields
        ));
        assert!(is_thinking_param_rejection(
            400,
            r#"{"error":"unknown field reasoning_effort"}"#,
            &fields
        ));
        assert!(!is_thinking_param_rejection(
            400,
            r#"{"error":"max_tokens is too large"}"#,
            &fields
        ));
        assert!(!is_thinking_param_rejection(
            500,
            r#"{"error":"unknown param"}"#,
            &fields
        ));
        let empty = serde_json::Map::new();
        assert!(!is_thinking_param_rejection(
            400,
            r#"{"error":"unknown param"}"#,
            &empty
        ));
    }

    #[test]
    fn strip_think_blocks_removes_reasoning() {
        assert_eq!(
            strip_think_blocks("<think>先想一想</think>\n\n你好"),
            "\n\n你好"
        );
        assert_eq!(
            strip_think_blocks("前缀<THINK>abc</THINK>后缀"),
            "前缀后缀"
        );
        assert_eq!(strip_think_blocks("<think>未闭合的思考"), "");
        assert_eq!(strip_think_blocks("只有闭合</think>译文"), "译文");
        assert_eq!(
            strip_think_blocks("<thinking>保留</thinking>"),
            "<thinking>保留</thinking>"
        );
        assert_eq!(strip_think_blocks("正常译文"), "正常译文");
    }
}
