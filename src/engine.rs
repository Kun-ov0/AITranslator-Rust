use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
use crate::rules::{CleanRule, VerificationRule};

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
}

#[derive(Debug, Clone)]
pub struct ManualRequest {
    pub id: u64,
    pub input: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub params: TranslateParams,
    pub communicator: CommunicatorConfig,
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
            .worker_threads(2)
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
        let client_result = self.build_client(&job.communicator);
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
            speed: 0.0,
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
        let client_result = self.build_client(&request.communicator);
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
                .map(|(text, _)| text)
                .map_err(|err| err.message());
            let _ = tx.try_send(EngineEvent::ManualFinished {
                id: request.id,
                result,
            });
        });
    }

    fn build_client(&self, config: &CommunicatorConfig) -> Result<OpenAiClient, AppError> {
        match config.communicator_type {
            CommunicatorType::OpenAI => {
                config.validate().map_err(AppError::known)?;
                OpenAiClient::new(
                    &config.server_url,
                    &config.api_key,
                    &config.model,
                    &config.extended_params,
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
    speed: f64,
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

    async fn translate(&mut self) -> Result<(), AppError> {
        match self.job.translate_type {
            TranslateType::Kv => self.translate_kv().await,
            TranslateType::Tpp => self.translate_tpp().await,
            TranslateType::Srt => self.translate_srt().await,
            TranslateType::Txt => self.translate_txt().await,
            TranslateType::Unknow => Err(AppError::known("不支持的翻译文件类型")),
        }
    }

    fn calculate_progress(&self) {
        let progress = self.data.get_progress();
        self.emit_state(TaskState::Translating, Some(progress), None);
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

    // ===== 单条/批量翻译辅助 =====

    fn example_last(&self) -> String {
        self.example
            .last()
            .map(|d| d.content_str().to_string())
            .unwrap_or_default()
    }

    async fn try_translate(
        &mut self,
        text: &str,
        prompt_with_text: &str,
        use_history: bool,
        kind: TryType,
    ) -> Result<String, AppError> {
        if self.example.is_empty() {
            return Err(AppError::known("提示词模板为空"));
        }
        let headers: Vec<ExampleDialogue> = self.example[..self.example.len() - 1].to_vec();
        let histories: Vec<ExampleDialogue> = if use_history {
            self.history.iter().cloned().collect()
        } else {
            Vec::new()
        };
        let param = match kind {
            TryType::Single => self.job.template.params_single.clone(),
            TryType::Mult => self.job.template.params_mult.clone(),
            TryType::Retry => self.job.template.params_retry.clone(),
        };
        let input = format!("{prompt_with_text}{text}");
        let (result, speed) = self
            .client
            .translate(&param, &headers, &histories, &input, &self.cancel)
            .await?;
        self.speed = speed;
        self.emit_state(TaskState::Translating, None, Some(speed));
        Ok(result)
    }

    async fn translate_single(
        &mut self,
        value: &str,
        use_history: bool,
        retry: bool,
    ) -> Result<String, AppError> {
        let escape = ["\r\n", "\n", "\t"];
        let (positions, processed) = calculate_newline_positions(value, &escape);
        let prompt = self.example_last();
        let kind = if retry { TryType::Retry } else { TryType::Single };
        let result = self
            .try_translate(&processed, &prompt, use_history, kind)
            .await?;
        Ok(insert_newlines(&result, &positions))
    }

    async fn translate_no_reset_newline(
        &mut self,
        value: &str,
        use_history: bool,
        kind: TryType,
    ) -> Result<String, AppError> {
        let prompt = self.example_last();
        self.try_translate(value, &prompt, use_history, kind).await
    }

    async fn translate_mult(
        &mut self,
        merge_values: &[String],
        use_history: bool,
    ) -> Result<Option<Vec<String>>, AppError> {
        let escape = ["\r\n", "\n", "\t"];
        let mut positions_list = Vec::with_capacity(merge_values.len());
        let mut processed = Vec::with_capacity(merge_values.len());
        for s in merge_values {
            let (pos, text) = calculate_newline_positions(s, &escape);
            positions_list.push(pos);
            processed.push(text);
        }
        let joined = processed.join("\n");
        let prompt = format!("{}\n", self.example_last());
        let result = self
            .try_translate(&joined, &prompt, use_history, TryType::Mult)
            .await?;
        let parts: Vec<&str> = result.split('\n').collect();
        if parts.len() != merge_values.len() {
            return Ok(None);
        }
        let out = parts
            .iter()
            .enumerate()
            .map(|(i, s)| insert_newlines(s, &positions_list[i]))
            .collect();
        Ok(Some(out))
    }

    /// KV/Tpp 的结果校验：不通过则重翻一次。
    async fn result_verification(
        &mut self,
        source: &str,
        translated: &mut String,
    ) -> Result<bool, AppError> {
        if let Err(error) = self.verification.check(source, translated) {
            self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
            self.log(format!("[{now}]{error}，正在尝试重新翻译..."));
            let re = self.translate_single(source, false, true).await?;
            match self.verification.check(source, &re) {
                Ok(()) => {
                    *translated = re;
                }
                Err(err2) => {
                    self.log(format!("\r\n{source}\r\n    ⬇\r\n{re}"));
                    self.log(format!(
                        "[{now}]{err2},重试翻译仍未达标，记录到错误列表。"
                    ));
                    *translated = re;
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    // ===== 各类型翻译流程 =====

    async fn translate_kv(&mut self) -> Result<(), AppError> {
        const MAX_LENGTH: usize = 100;
        let mut length = 0usize;
        let mut merge_keys: Vec<String> = Vec::new();
        let mut merge_values: Vec<String> = Vec::new();
        let entries: Vec<(String, String)> = match &self.data {
            TranslateData::Kv(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => return Ok(()),
        };
        let total = entries.len();
        for (idx, (key, value)) in entries.into_iter().enumerate() {
            let mut value = value;
            for (k, v) in &self.replaces {
                if !k.is_empty() {
                    value = value.replace(k, v);
                }
            }
            merge_keys.push(key);
            merge_values.push(value.clone());
            length += value.chars().count();

            if length >= MAX_LENGTH || idx + 1 == total {
                let results: Option<Vec<String>> = if merge_values.len() == 1 {
                    Some(vec![self.translate_single(&merge_values[0], true, false).await?])
                } else {
                    self.translate_mult(&merge_values, true).await?
                };

                match results {
                    Some(results) => {
                        for i in 0..merge_values.len() {
                            let source = merge_values[i].clone();
                            let key = merge_keys[i].clone();
                            let mut translated = results[i].clone();
                            let ok = self.result_verification(&source, &mut translated).await?;
                            if ok {
                                if let TranslateData::Kv(d) = &mut self.data {
                                    d.successful.insert(key.clone(), translated.clone());
                                }
                                self.add_history(&source, &translated);
                                self.log(format!("\r\n{key}\r\n    ⬇\r\n{translated}"));
                            } else {
                                if let TranslateData::Kv(d) = &mut self.data {
                                    d.failed.insert(key.clone(), translated.clone());
                                }
                            }
                            self.calculate_progress();
                        }
                    }
                    None => {
                        self.log(format!("[{now}]批量翻译换行数量不匹配，改为逐条翻译。"));
                        for i in 0..merge_values.len() {
                            let source = merge_values[i].clone();
                            let key = merge_keys[i].clone();
                            let mut translated = self.translate_single(&source, true, false).await?;
                            let ok = self.result_verification(&source, &mut translated).await?;
                            if ok {
                                if let TranslateData::Kv(d) = &mut self.data {
                                    d.successful.insert(key.clone(), translated.clone());
                                }
                                self.add_history(&source, &translated);
                                self.log(format!("\r\n{key}\r\n    ⬇\r\n{translated}"));
                            } else {
                                if let TranslateData::Kv(d) = &mut self.data {
                                    d.failed.insert(key.clone(), translated.clone());
                                }
                            }
                            self.calculate_progress();
                        }
                    }
                }
                self.save_files()?;
                merge_keys.clear();
                merge_values.clear();
                length = 0;
            }
        }
        Ok(())
    }

    async fn translate_tpp(&mut self) -> Result<(), AppError> {
        const MAX_LENGTH: usize = 100;
        let mut length = 0usize;
        let mut merge_keys: Vec<String> = Vec::new();
        let mut merge_values: Vec<String> = Vec::new();
        let entries: Vec<(String, String)> = match &self.data {
            TranslateData::Tpp(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (k.clone(), v.clone().unwrap_or_default()))
                .collect(),
            _ => return Ok(()),
        };
        let total = entries.len();
        for (idx, (key, value)) in entries.into_iter().enumerate() {
            let mut value = value;
            for (k, v) in &self.replaces {
                if !k.is_empty() {
                    value = value.replace(k, v);
                }
            }
            merge_keys.push(key);
            merge_values.push(value.clone());
            length += value.chars().count();

            if length >= MAX_LENGTH || idx + 1 == total {
                let results: Option<Vec<String>> = if merge_values.len() == 1 {
                    Some(vec![self.translate_single(&merge_values[0], true, false).await?])
                } else {
                    self.translate_mult(&merge_values, true).await?
                };

                match results {
                    Some(results) => {
                        for i in 0..merge_values.len() {
                            let source = merge_values[i].clone();
                            let key = merge_keys[i].clone();
                            let mut translated = results[i].clone();
                            let ok = self.result_verification(&source, &mut translated).await?;
                            if ok {
                                if let TranslateData::Tpp(d) = &mut self.data {
                                    d.successful.insert(key.clone(), Some(translated.clone()));
                                }
                                self.add_history(&source, &translated);
                                self.log(format!("\r\n{key}\r\n    ⬇\r\n{translated}"));
                            } else {
                                if let TranslateData::Tpp(d) = &mut self.data {
                                    d.failed.insert(key.clone(), Some(translated.clone()));
                                }
                            }
                            self.calculate_progress();
                        }
                    }
                    None => {
                        self.log(format!("[{now}]批量翻译换行数量不匹配，改为逐条翻译。"));
                        for i in 0..merge_values.len() {
                            let source = merge_values[i].clone();
                            let key = merge_keys[i].clone();
                            let mut translated = self.translate_single(&source, true, false).await?;
                            let ok = self.result_verification(&source, &mut translated).await?;
                            if ok {
                                if let TranslateData::Tpp(d) = &mut self.data {
                                    d.successful.insert(key.clone(), Some(translated.clone()));
                                }
                                self.add_history(&source, &translated);
                                self.log(format!("\r\n{key}\r\n    ⬇\r\n{translated}"));
                            } else {
                                if let TranslateData::Tpp(d) = &mut self.data {
                                    d.failed.insert(key.clone(), Some(translated.clone()));
                                }
                            }
                            self.calculate_progress();
                        }
                    }
                }
                self.save_files()?;
                merge_keys.clear();
                merge_values.clear();
                length = 0;
            }
        }
        Ok(())
    }

    async fn translate_srt(&mut self) -> Result<(), AppError> {
        let entries: Vec<(usize, SrtEntry)> = match &self.data {
            TranslateData::Srt(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            _ => return Ok(()),
        };
        for (key, value) in entries {
            let mut source = value.text.clone();
            for (k, v) in &self.replaces {
                if !k.is_empty() {
                    source = source.replace(k, v);
                }
            }
            let mut translated = self
                .translate_no_reset_newline(&source, true, TryType::Single)
                .await?;

            if let Err(error) = self.verification.check(&source, &translated) {
                self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
                self.log(format!("[{now}]{error}，正在尝试重新翻译..."));
                translated = self
                    .translate_no_reset_newline(&source, true, TryType::Retry)
                    .await?;
                if let Err(error2) = self.verification.check(&source, &translated) {
                    let mut failed_entry = value.clone();
                    failed_entry.text = translated.clone();
                    if let TranslateData::Srt(d) = &mut self.data {
                        d.failed.insert(key, failed_entry);
                    }
                    self.save_failed_file()?;
                    self.calculate_progress();
                    self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
                    self.log(format!(
                        "[{now}]{error2}，重试翻译仍未达标，记录到错误列表。"
                    ));
                    continue;
                }
            }

            let mut ok_entry = value.clone();
            ok_entry.text = translated.clone();
            if let TranslateData::Srt(d) = &mut self.data {
                d.successful.insert(key, ok_entry);
            }
            self.save_successful_file()?;
            self.add_history(&source, &translated);
            self.calculate_progress();
            self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
        }
        Ok(())
    }

    async fn translate_txt(&mut self) -> Result<(), AppError> {
        const MAX_LENGTH: usize = 200;
        let mut length = 0usize;
        let mut merge_keys: Vec<usize> = Vec::new();
        let mut merge_values: Vec<String> = Vec::new();
        let entries: Vec<(usize, String)> = match &self.data {
            TranslateData::Txt(d) => d
                .not_translated
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            _ => return Ok(()),
        };
        let total = entries.len();
        for (idx, (key, value)) in entries.into_iter().enumerate() {
            let mut value = value;
            for (k, v) in &self.replaces {
                if !k.is_empty() {
                    value = value.replace(k, v);
                }
            }
            merge_keys.push(key);
            merge_values.push(value.clone());
            length += value.chars().count();

            if length > MAX_LENGTH || idx + 1 == total {
                if merge_values.len() == 1 {
                    let translated = self
                        .translate_no_reset_newline(&merge_values[0], true, TryType::Single)
                        .await?;
                    let source = merge_values[0].clone();
                    self.txt_verify_and_store(merge_keys[0], &source, translated)
                        .await?;
                } else {
                    let source_data = merge_values.join("\n");
                    let result_mult = self
                        .translate_no_reset_newline(&source_data, true, TryType::Mult)
                        .await?;
                    let results: Vec<String> = result_mult.split('\n').map(|s| s.to_string()).collect();
                    if results.len() != merge_values.len() {
                        self.log(format!("[{now}]批量翻译换行数量不匹配，改为逐条翻译。"));
                        for i in 0..merge_values.len() {
                            let source = merge_values[i].clone();
                            let translated = self
                                .translate_no_reset_newline(&source, true, TryType::Single)
                                .await?;
                            self.txt_verify_and_store(merge_keys[i], &source, translated)
                                .await?;
                        }
                    } else {
                        for i in 0..merge_values.len() {
                            let source = merge_values[i].clone();
                            let translated = results[i].clone();
                            self.txt_verify_and_store(merge_keys[i], &source, translated)
                                .await?;
                        }
                    }
                }
                self.save_files()?;
                self.calculate_progress();
                merge_keys.clear();
                merge_values.clear();
                length = 0;
            }
        }
        Ok(())
    }

    async fn txt_verify_and_store(
        &mut self,
        key: usize,
        source: &str,
        mut translated: String,
    ) -> Result<(), AppError> {
        if let Err(error) = self.verification.check(source, &translated) {
            self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
            self.log(format!("[{now}]{error}，正在尝试重新翻译..."));
            translated = self
                .translate_no_reset_newline(source, true, TryType::Retry)
                .await?;
            if let Err(error2) = self.verification.check(source, &translated) {
                self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
                self.log(format!(
                    "[{now}]{error2}，重试翻译仍未达标，记录到错误列表。"
                ));
                if let TranslateData::Txt(d) = &mut self.data {
                    d.failed.insert(key, translated);
                }
                return Ok(());
            }
        }
        if let TranslateData::Txt(d) = &mut self.data {
            d.successful.insert(key, translated.clone());
        }
        self.add_history(source, &translated);
        self.log(format!("\r\n{source}\r\n    ⬇\r\n{translated}"));
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TryType {
    Single,
    Mult,
    Retry,
}

// ===== OpenAI 兼容客户端 =====

struct OpenAiClient {
    client: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    extended_params: String,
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

impl OpenAiClient {
    fn new(
        base_url: &str,
        api_key: &str,
        model: &str,
        extended_params: &str,
        log_tx: Sender<EngineEvent>,
    ) -> Result<Self, AppError> {
        let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(600))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| AppError::known(format!("创建HTTP客户端失败: {e}")))?;
        Ok(Self {
            client,
            url,
            api_key: api_key.to_string(),
            model: model.to_string(),
            extended_params: extended_params.to_string(),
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
    ) -> Result<(String, f64), AppError> {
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
        let mut body = serde_json::to_string(&request)
            .map_err(|e| AppError::known(format!("构造请求失败: {e}")))?;
        let extra = self.extended_params.trim().trim_start_matches(',').trim();
        if !extra.is_empty() && body.ends_with('}') {
            body.pop();
            body.push(',');
            body.push_str(extra);
            body.push('}');
        }

        let mut try_count = 0;
        loop {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled("按下暂停按钮".to_string()));
            }
            let started = Instant::now();
            let mut builder = self
                .client
                .post(&self.url)
                .header("Content-Type", "application/json")
                .body(body.clone());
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
                    if err.is_timeout() {
                        self.log_line("接收数据超时！").await;
                        try_count += 1;
                        if try_count >= 3 {
                            return Err(AppError::known("错误:多次接收数据超时！"));
                        }
                    } else {
                        self.log_line(&err.to_string()).await;
                        try_count += 1;
                        if try_count >= 3 {
                            return Err(AppError::known("错误:多次连接服务失败！"));
                        }
                    }
                    sleep_cancellable(cancel, Duration::from_secs(1)).await?;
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
                    try_count += 1;
                    if try_count >= 3 {
                        return Err(AppError::known("错误:多次连接服务失败！"));
                    }
                    sleep_cancellable(cancel, Duration::from_secs(1)).await?;
                    continue;
                }
            };

            if status.is_success() {
                match serde_json::from_str::<serde_json::Value>(&json_result) {
                    Ok(value) => {
                        let content = value["choices"][0]["message"]["content"]
                            .as_str()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let elapsed = started.elapsed().as_secs_f64().max(0.001);
                        let speed = value["usage"]["completion_tokens"]
                            .as_u64()
                            .map(|tokens| tokens as f64 / elapsed)
                            .unwrap_or(0.0);
                        return Ok((content, speed));
                    }
                    Err(_) => {
                        self.log_line(&format!("解析返回数据失败,返回数据为:{json_result}"))
                            .await;
                        try_count += 1;
                        if try_count >= 3 {
                            return Err(AppError::known("错误:多次解析返回数据失败！"));
                        }
                        sleep_cancellable(cancel, Duration::from_secs(1)).await?;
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
            try_count += 1;
            if try_count >= 3 {
                return Err(AppError::known("错误:多次回复状态错误！"));
            }
            sleep_cancellable(cancel, Duration::from_secs(1)).await?;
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
