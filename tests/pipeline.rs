use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ai_translator::engine::{Engine, EngineEvent, TaskJob, TaskOutcome};
use ai_translator::model::{
    CommunicatorConfig, CommunicatorType, DefaultTemplateConfig, GenerateFileType, TaskConfig,
    TaskState, TranslateParams, TranslateType,
};
use ai_translator::paths::AppPaths;
use ai_translator::persist::{StrMap, save_json};

/// 极简 OpenAI 兼容 mock 服务，用于验证完整翻译流水线。
/// 每个连接在独立线程处理，可模拟延迟并统计最大并发请求数。
struct MockServer {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    max_in_flight: Arc<AtomicUsize>,
}

impl MockServer {
    fn start() -> Self {
        Self::start_with(Duration::ZERO)
    }

    fn start_with(delay: Duration) -> Self {
        Self::start_with_options(delay, 0)
    }

    fn start_with_options(delay: Duration, fail_first: usize) -> Self {
        Self::start_with_full_options(delay, fail_first, 0, false, false)
    }

    /// 模拟模型漏行：输出行数达到 min_lines 时只返回一行译文。
    fn start_with_mismatch(min_lines: usize) -> Self {
        Self::start_with_full_options(Duration::ZERO, 0, min_lines, false, false)
    }

    /// 模拟严格服务端：请求体带有关闭思考字段时返回 400 未知参数错误。
    fn start_rejecting_thinking() -> Self {
        Self::start_with_full_options(Duration::ZERO, 0, 0, true, false)
    }

    /// 模拟忽略关闭思考参数、仍在 content 中输出 <think> 块的模型。
    fn start_with_think() -> Self {
        Self::start_with_full_options(Duration::ZERO, 0, 0, false, true)
    }

    fn start_with_full_options(
        delay: Duration,
        fail_first: usize,
        mismatch_min_lines: usize,
        reject_thinking: bool,
        wrap_think: bool,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_thread = requests.clone();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let in_flight_thread = in_flight.clone();
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight_thread = max_in_flight.clone();
        let fail_first = Arc::new(AtomicUsize::new(fail_first));
        let fail_first_thread = fail_first.clone();
        let mismatch_min_lines = Arc::new(mismatch_min_lines);
        let mismatch_thread = mismatch_min_lines.clone();
        let reject_thinking = Arc::new(reject_thinking);
        let reject_thread = reject_thinking.clone();
        let wrap_think = Arc::new(wrap_think);
        let wrap_thread = wrap_think.clone();
        thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let requests = requests_thread.clone();
                        let in_flight = in_flight_thread.clone();
                        let max_in_flight = max_in_flight_thread.clone();
                        let fail_first = fail_first_thread.clone();
                        let mismatch_min_lines = mismatch_thread.clone();
                        let reject_thinking = reject_thread.clone();
                        let wrap_think = wrap_thread.clone();
                        thread::spawn(move || {
                            let _ = handle_connection(
                                stream,
                                &requests,
                                delay,
                                &in_flight,
                                &max_in_flight,
                                &fail_first,
                                &mismatch_min_lines,
                                &reject_thinking,
                                &wrap_think,
                            );
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            stop,
            requests,
            max_in_flight,
        }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_connection(
    stream: TcpStream,
    requests: &Arc<Mutex<Vec<String>>>,
    delay: Duration,
    in_flight: &Arc<AtomicUsize>,
    max_in_flight: &Arc<AtomicUsize>,
    fail_first: &Arc<AtomicUsize>,
    mismatch_min_lines: &Arc<usize>,
    reject_thinking: &Arc<bool>,
    wrap_think: &Arc<bool>,
) -> std::io::Result<()> {
    let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    max_in_flight.fetch_max(current, Ordering::SeqCst);
    let result = handle_connection_inner(
        stream,
        requests,
        delay,
        fail_first,
        mismatch_min_lines,
        reject_thinking,
        wrap_think,
    );
    in_flight.fetch_sub(1, Ordering::SeqCst);
    result
}

fn handle_connection_inner(
    mut stream: TcpStream,
    requests: &Arc<Mutex<Vec<String>>>,
    delay: Duration,
    fail_first: &Arc<AtomicUsize>,
    mismatch_min_lines: &Arc<usize>,
    reject_thinking: &Arc<bool>,
    wrap_think: &Arc<bool>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer = Vec::new();
    let mut temp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut temp)?;
        if n == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&temp[..n]);
        if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let content_length = headers
        .lines()
        .find_map(|line| {
            let lower = line.to_ascii_lowercase();
            lower
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while buffer.len() < header_end + content_length {
        let n = stream.read(&mut temp)?;
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&temp[..n]);
    }
    let body = String::from_utf8_lossy(&buffer[header_end..header_end + content_length.min(buffer.len() - header_end)]);
    requests.lock().unwrap().push(body.to_string());
    if !delay.is_zero() {
        thread::sleep(delay);
    }
    let should_fail = fail_first
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok();
    if should_fail {
        let payload = r#"{"error":{"message":"server error"}}"#;
        let response = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        stream.write_all(response.as_bytes())?;
        return stream.flush();
    }
    let has_thinking = [
        "chat_template_kwargs",
        "reasoning_effort",
        "enable_thinking",
        "\"thinking\"",
    ]
    .iter()
    .any(|k| body.contains(k));
    if **reject_thinking && has_thinking {
        let payload = r#"{"error":{"message":"Unrecognized request argument supplied: chat_template_kwargs"}}"#;
        let response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        stream.write_all(response.as_bytes())?;
        return stream.flush();
    }
    let content = translate_request(&body);
    let min_lines = **mismatch_min_lines;
    let content = if min_lines > 0 && content.lines().count() >= min_lines {
        content.lines().next().unwrap_or("").to_string()
    } else {
        content
    };
    let content = if **wrap_think {
        format!("<think>先分析一下原文</think>\n{content}")
    } else {
        content
    };
    let payload = serde_json::json!({
        "choices": [{"message": {"role": "assistant", "content": content}}],
        "usage": {"completion_tokens": 8}
    })
    .to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

fn translate_request(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let messages = value["messages"].as_array().cloned().unwrap_or_default();
    let user_content = messages
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .to_string();
    // 编号批量请求："1. 原文\n2. 原文..."，按编号逐条返回译文
    let numbered: Vec<(&str, &str)> = user_content
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (num, rest) = line.split_once(". ")?;
            if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                Some((num, rest))
            } else {
                None
            }
        })
        .collect();
    if numbered.first().map(|(num, _)| *num) == Some("1") {
        return numbered
            .iter()
            .map(|(num, text)| format!("{num}. {}", translate_line(text)))
            .collect::<Vec<_>>()
            .join("\n");
    }
    let input = user_content
        .rsplit_once('：')
        .map(|(_, rest)| rest)
        .unwrap_or(&user_content)
        .trim_start_matches('\n');
    input
        .split('\n')
        .map(translate_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn translate_line(line: &str) -> String {
    if line.contains("こんにちは") {
        "你好".to_string()
    } else if line.contains("さようなら") {
        "再见".to_string()
    } else if line.contains("ありがとう") {
        "谢谢".to_string()
    } else if line.contains("Hello") {
        "你好世界".to_string()
    } else {
        "译文".to_string()
    }
}

fn last_user_content(body: &serde_json::Value) -> &str {
    body["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find(|m| m["role"] == "user")
                .and_then(|m| m["content"].as_str())
        })
        .unwrap_or("")
}

fn make_base() -> AppPaths {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ai-translator-test-{}-{}-{}",
        std::process::id(),
        chrono::Local::now().timestamp_nanos_opt().unwrap_or(0),
        TEST_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    let paths = AppPaths::new(dir);
    paths.ensure_layout().expect("extract embedded templates");
    paths
}

fn write_test_template(paths: &AppPaths, name: &str, clean: &str, verify: &str, prompt: &str) {
    let mut cfg = DefaultTemplateConfig::ui_default();
    cfg.template_dic = Some("日文→中文".to_string());
    cfg.prompt_template = Some(prompt.to_string());
    cfg.replace_template = Some("空".to_string());
    cfg.clean_template = Some(clean.to_string());
    cfg.verification_template = Some(verify.to_string());
    cfg.history_count = 1;
    cfg.params_mult = TranslateParams {
        max_tokens: 512,
        temperature: 0.2,
        frequency_penalty: 0.0,
        presence_penalty: 0.0,
        top_p: 0.9,
        stops: vec!["<|im_end|>".to_string()],
    };
    cfg.params_single = cfg.params_mult.clone();
    cfg.params_retry = cfg.params_mult.clone();
    save_json(&paths.template_config_file(name), &cfg).unwrap();
}

fn wait_for_finish(rx: &async_channel::Receiver<EngineEvent>, dic: &str) -> (TaskOutcome, Vec<String>) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut logs = Vec::new();
    loop {
        if Instant::now() > deadline {
            panic!("等待任务完成超时，日志：\n{}", logs.join("\n"));
        }
        match rx.try_recv() {
            Ok(EngineEvent::Log(line)) => logs.push(line),
            Ok(EngineEvent::TaskFinished { dic: d, outcome }) if d == dic => {
                return (outcome, logs);
            }
            Ok(_) => {}
            Err(async_channel::TryRecvError::Empty) => thread::sleep(Duration::from_millis(20)),
            Err(async_channel::TryRecvError::Closed) => panic!("事件通道已关闭"),
        }
    }
}

fn communicator(server: &MockServer) -> CommunicatorConfig {
    CommunicatorConfig {
        communicator_type: CommunicatorType::OpenAI,
        server_url: server.base_url(),
        api_key: "test-key".to_string(),
        model: "mock-model".to_string(),
        ..Default::default()
    }
}

#[test]
fn kv_pipeline_cleans_translates_and_merges() {
    let paths = make_base();
    write_test_template(&paths, "测试模板", "默认", "文本", "其他");
    let server = MockServer::start();

    let dic = "kvtask";
    let task_dir = paths.task_dir(dic);
    fs::create_dir_all(&task_dir).unwrap();

    let mut source = StrMap::new();
    source.insert("こんにちは".to_string(), "こんにちは".to_string());
    source.insert("さようなら".to_string(), "さようなら".to_string());
    source.insert("12345".to_string(), "12345".to_string());
    source.insert("hello".to_string(), "hello".to_string());
    save_json(
        &paths.data_file(dic, TranslateType::Kv, GenerateFileType::Source),
        &source,
    )
    .unwrap();

    let task_config = TaskConfig {
        file_name: "input.json".to_string(),
        template_config: Some("测试模板".to_string()),
        translate_type: TranslateType::Kv,
        progress: 0.0,
        replaces: Default::default(),
        state: TaskState::Pause,
    };
    save_json(&task_dir.join("配置文件.json"), &task_config).unwrap();

    let bundle = ai_translator::engine::load_template_bundle(&paths, "测试模板").unwrap();
    let mut replaces = bundle.replaces.clone();
    for (k, v) in &task_config.replaces {
        replaces.insert(k.clone(), v.clone());
    }
    let job = TaskJob {
        dic_name: dic.to_string(),
        file_name: "input.json".to_string(),
        translate_type: TranslateType::Kv,
        template: bundle.config,
        replaces,
        example: bundle.example,
        clean_rule: bundle.clean_rule,
        verification_rule: bundle.verification_rule,
        communicator: communicator(&server),
        translate_failed_again: false,
        translate_failed_times: 0,
        disable_thinking: false,
        max_workers: 4,
    };

    let (tx, rx) = async_channel::unbounded();
    let engine = Engine::new(paths.clone(), tx);
    engine.start_task(job);
    let (outcome, logs) = wait_for_finish(&rx, dic);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));

    // 清理规则（默认）应过滤纯数字与纯英文，只保留日文
    let cleaned: StrMap = ai_translator::persist::load_json(
        &paths.data_file(dic, TranslateType::Kv, GenerateFileType::Cleaned),
    )
    .unwrap();
    assert_eq!(cleaned.len(), 2);
    assert!(cleaned.contains_key("こんにちは"));
    assert!(cleaned.contains_key("さようなら"));

    let successful: StrMap = ai_translator::persist::load_json(
        &paths.data_file(dic, TranslateType::Kv, GenerateFileType::Successful),
    )
    .unwrap();
    assert_eq!(successful.get("こんにちは").map(String::as_str), Some("你好"));
    assert_eq!(successful.get("さようなら").map(String::as_str), Some("再见"));

    let merged: StrMap = ai_translator::persist::load_json(&paths.merged_file(dic, "input.json")).unwrap();
    assert_eq!(merged.len(), 2);
    assert_eq!(merged.get("こんにちは").map(String::as_str), Some("你好"));
    assert_eq!(merged.get("さようなら").map(String::as_str), Some("再见"));

    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn shipped_templates_load_and_rules_parse() {
    let paths = make_base();

    // 所有随附模板配置都应能加载，且规则脚本能被原生解析。
    for name in [
        "文本 日→中 ChatML",
        "游戏 日→中 ChatML",
        "字幕 日→中 ChatML",
        "文本 英→中 ChatML",
        "游戏 英→中 ChatML",
        "字幕 英→中 ChatML",
    ] {
        let bundle = ai_translator::engine::load_template_bundle(&paths, name)
            .unwrap_or_else(|e| panic!("加载模板[{name}]失败: {e}"));
        assert!(!bundle.example.is_empty(), "模板[{name}]提示词为空");
    }

    let clean_default = ai_translator::rules::CleanRule::load(
        &paths.template_file("日文→中文", ai_translator::model::TemplateType::Clean, "默认"),
    )
    .unwrap();
    let kept = clean_default.keep(&[
        "こんにちは".to_string(),
        "12345".to_string(),
        "hello".to_string(),
        "ＡＢＣ".to_string(),
    ]);
    assert_eq!(kept, vec!["こんにちは".to_string()]);

    let clean_game = ai_translator::rules::CleanRule::load(
        &paths.template_file("日文→中文", ai_translator::model::TemplateType::Clean, "游戏"),
    )
    .unwrap();
    let kept = clean_game.keep(&["こんにちは".to_string(), "12345".to_string()]);
    assert!(kept.contains(&"こんにちは".to_string()));
    assert!(!kept.contains(&"12345".to_string()));

    let verify_game = ai_translator::rules::VerificationRule::load(
        &paths.template_file(
            "日文→中文",
            ai_translator::model::TemplateType::Verification,
            "游戏",
        ),
    )
    .unwrap();
    assert_eq!(
        verify_game,
        ai_translator::rules::VerificationRule::Game { japanese: true }
    );
    assert!(verify_game.check("こんにちは", "你好").is_ok());
    assert!(verify_game.check("こんにちは", "こんにちは").is_err());

    let verify_text = ai_translator::rules::VerificationRule::load(
        &paths.template_file(
            "日文→中文",
            ai_translator::model::TemplateType::Verification,
            "文本",
        ),
    )
    .unwrap();
    assert_eq!(
        verify_text,
        ai_translator::rules::VerificationRule::TextLength { max_extra: 100 }
    );

    let verify_subtitle = ai_translator::rules::VerificationRule::load(
        &paths.template_file(
            "日文→中文",
            ai_translator::model::TemplateType::Verification,
            "字幕",
        ),
    )
    .unwrap();
    assert_eq!(verify_subtitle, ai_translator::rules::VerificationRule::Subtitle);

    let verify_none = ai_translator::rules::VerificationRule::load(
        &paths.template_file(
            "日文→中文",
            ai_translator::model::TemplateType::Verification,
            "不校验",
        ),
    )
    .unwrap();
    assert_eq!(verify_none, ai_translator::rules::VerificationRule::None);

    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn txt_pipeline_translates_and_merges() {
    let paths = make_base();
    write_test_template(&paths, "测试模板", "不清理", "文本", "其他");
    let server = MockServer::start();

    let dic = "txttask";
    let task_dir = paths.task_dir(dic);
    fs::create_dir_all(&task_dir).unwrap();
    let source = vec![
        "こんにちは".to_string(),
        "ありがとう".to_string(),
        "Hello".to_string(),
    ];
    ai_translator::persist::save_txt(
        &paths.data_file(dic, TranslateType::Txt, GenerateFileType::Source),
        &source,
    )
    .unwrap();

    let bundle = ai_translator::engine::load_template_bundle(&paths, "测试模板").unwrap();
    let job = TaskJob {
        dic_name: dic.to_string(),
        file_name: "story.txt".to_string(),
        translate_type: TranslateType::Txt,
        template: bundle.config,
        replaces: bundle.replaces,
        example: bundle.example,
        clean_rule: bundle.clean_rule,
        verification_rule: bundle.verification_rule,
        communicator: communicator(&server),
        translate_failed_again: false,
        translate_failed_times: 0,
        disable_thinking: false,
        max_workers: 4,
    };
    let (tx, rx) = async_channel::unbounded();
    let engine = Engine::new(paths.clone(), tx);
    engine.start_task(job);
    let (outcome, logs) = wait_for_finish(&rx, dic);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));

    let merged = ai_translator::persist::load_txt(&paths.merged_file(dic, "story.txt")).unwrap();
    assert_eq!(merged, vec!["你好".to_string(), "谢谢".to_string(), "你好世界".to_string()]);
    let _ = fs::remove_dir_all(paths.base());
}

fn run_txt_task(
    paths: &AppPaths,
    server: &MockServer,
    dic: &str,
    extended_params: &str,
    disable_thinking: bool,
) -> (TaskOutcome, Vec<String>) {
    write_test_template(paths, "测试模板", "不清理", "文本", "其他");
    let task_dir = paths.task_dir(dic);
    fs::create_dir_all(&task_dir).unwrap();
    let source = vec!["こんにちは".to_string()];
    ai_translator::persist::save_txt(
        &paths.data_file(dic, TranslateType::Txt, GenerateFileType::Source),
        &source,
    )
    .unwrap();
    let bundle = ai_translator::engine::load_template_bundle(paths, "测试模板").unwrap();
    let mut comm = communicator(server);
    comm.extended_params = extended_params.to_string();
    let job = TaskJob {
        dic_name: dic.to_string(),
        file_name: "story.txt".to_string(),
        translate_type: TranslateType::Txt,
        template: bundle.config,
        replaces: bundle.replaces,
        example: bundle.example,
        clean_rule: bundle.clean_rule,
        verification_rule: bundle.verification_rule,
        communicator: comm,
        translate_failed_again: false,
        translate_failed_times: 0,
        disable_thinking,
        max_workers: 4,
    };
    let (tx, rx) = async_channel::unbounded();
    let engine = Engine::new(paths.clone(), tx);
    engine.start_task(job);
    wait_for_finish(&rx, dic)
}

#[test]
fn disable_thinking_injects_flags_and_merges_extended_params() {
    // 开启开关：mock 地址为本地回环，按自建服务注入 chat_template_kwargs + reasoning_effort，
    // 并保留扩展参数里已有的 chat_template_kwargs 键。
    let paths = make_base();
    let server = MockServer::start();
    let (outcome, logs) = run_txt_task(
        &paths,
        &server,
        "thinkoff",
        r#","top_k": 20, "chat_template_kwargs": {"foo": true}"#,
        true,
    );
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));
    let requests = server.requests();
    assert!(!requests.is_empty());
    for raw in requests {
        let body: serde_json::Value = serde_json::from_str(&raw).expect("请求体应为合法 JSON");
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            serde_json::json!(false)
        );
        assert_eq!(body["chat_template_kwargs"]["foo"], serde_json::json!(true));
        assert_eq!(body["reasoning_effort"], serde_json::json!("none"));
        assert!(body.get("enable_thinking").is_none());
        assert_eq!(body["top_k"], serde_json::json!(20));
    }
    let _ = fs::remove_dir_all(paths.base());

    // 关闭开关：请求体不含思考相关字段，扩展参数仍然生效
    let paths = make_base();
    let server = MockServer::start();
    let (outcome, logs) = run_txt_task(&paths, &server, "thinkon", r#""top_k": 20"#, false);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));
    let requests = server.requests();
    assert!(!requests.is_empty());
    for raw in requests {
        let body: serde_json::Value = serde_json::from_str(&raw).expect("请求体应为合法 JSON");
        assert!(body.get("enable_thinking").is_none());
        assert!(body.get("chat_template_kwargs").is_none());
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(body["top_k"], serde_json::json!(20));
    }
    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn thinking_params_are_stripped_when_server_rejects_them() {
    // 严格服务端对思考参数返回 400：客户端应移除参数后立即重试，并记住不再发送
    let paths = make_base();
    let server = MockServer::start_rejecting_thinking();
    let (outcome, logs) = run_txt_task(&paths, &server, "thinkreject", r#""top_k": 20"#, true);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));
    let requests = server.requests();
    assert!(requests.len() >= 2, "应先携带思考参数被拒，再降级重试");
    let first: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(first["reasoning_effort"], serde_json::json!("none"));
    assert!(first.get("chat_template_kwargs").is_some());
    for raw in &requests[1..] {
        let body: serde_json::Value = serde_json::from_str(raw).unwrap();
        assert!(body.get("chat_template_kwargs").is_none());
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("enable_thinking").is_none());
        assert_eq!(body["top_k"], serde_json::json!(20));
    }
    assert!(
        logs.iter().any(|line| line.contains("自动移除")),
        "日志:\n{}",
        logs.join("\n")
    );
    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn think_blocks_are_stripped_from_model_output() {
    // 模型忽略关闭思考参数，仍在 content 中输出 <think> 块时，应剥离后再写入译文
    let paths = make_base();
    let server = MockServer::start_with_think();
    let (outcome, logs) = run_txt_task(&paths, &server, "thinkstrip", "", false);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));
    let merged =
        ai_translator::persist::load_txt(&paths.merged_file("thinkstrip", "story.txt")).unwrap();
    assert_eq!(merged, vec!["你好".to_string()]);
    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn concurrent_pool_translates_jobs_in_parallel() {
    let paths = make_base();
    write_test_template(&paths, "测试模板", "不清理", "文本", "其他");
    // 每个请求延迟 120ms，便于观察并发重叠
    let server = MockServer::start_with(Duration::from_millis(120));

    let dic = "concurrent";
    let task_dir = paths.task_dir(dic);
    fs::create_dir_all(&task_dir).unwrap();
    // 每行超过 200 字符，TXT 分组会拆成 4 个独立任务
    let long = "こんにちは".repeat(60);
    let source = vec![long.clone(), long.clone(), long.clone(), long];
    ai_translator::persist::save_txt(
        &paths.data_file(dic, TranslateType::Txt, GenerateFileType::Source),
        &source,
    )
    .unwrap();
    let bundle = ai_translator::engine::load_template_bundle(&paths, "测试模板").unwrap();
    let job = TaskJob {
        dic_name: dic.to_string(),
        file_name: "story.txt".to_string(),
        translate_type: TranslateType::Txt,
        template: bundle.config,
        replaces: bundle.replaces,
        example: bundle.example,
        clean_rule: bundle.clean_rule,
        verification_rule: bundle.verification_rule,
        communicator: communicator(&server),
        translate_failed_again: false,
        translate_failed_times: 0,
        disable_thinking: false,
        max_workers: 4,
    };
    let (tx, rx) = async_channel::unbounded();
    let engine = Engine::new(paths.clone(), tx);
    engine.start_task(job);
    let (outcome, logs) = wait_for_finish(&rx, dic);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));

    let peak = server.max_in_flight();
    assert!(peak >= 2, "应至少有两个请求并发执行，实际最大并发={peak}");
    assert!(peak <= 4, "并发数不应超过设置的 4，实际最大并发={peak}");

    let merged = ai_translator::persist::load_txt(&paths.merged_file(dic, "story.txt")).unwrap();
    assert_eq!(merged, vec!["你好".to_string(); 4]);
    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn transient_server_error_is_retried() {
    let paths = make_base();
    let server = MockServer::start_with_options(Duration::ZERO, 1);
    let (outcome, logs) = run_txt_task(&paths, &server, "retryonce", "", false);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));
    assert_eq!(
        server.requests().len(),
        2,
        "首次 500 后应自动重试并成功"
    );
    let _ = fs::remove_dir_all(paths.base());
}

#[test]
fn batch_line_mismatch_splits_instead_of_per_entry_fallback() {
    let paths = make_base();
    write_test_template(&paths, "测试模板", "不清理", "文本", "其他");
    // 模板默认带空行停止符，验证批量请求会移除它（编号输出为多行，空行会截断后续条目）
    let cfg_path = paths.template_config_file("测试模板");
    let mut cfg: DefaultTemplateConfig = ai_translator::persist::load_json(&cfg_path).unwrap();
    cfg.params_mult.stops = vec!["\n\n".to_string(), "<|im_end|>".to_string()];
    save_json(&cfg_path, &cfg).unwrap();
    // 输入行数 >= 3 时只返回一行，模拟模型漏行；2 条及以下正常返回
    let server = MockServer::start_with_mismatch(3);

    let dic = "splitbatch";
    let task_dir = paths.task_dir(dic);
    fs::create_dir_all(&task_dir).unwrap();
    let mut source = StrMap::new();
    for text in ["こんにちは", "さようなら", "ありがとう", "Hello"] {
        source.insert(text.to_string(), text.to_string());
    }
    save_json(
        &paths.data_file(dic, TranslateType::Kv, GenerateFileType::Source),
        &source,
    )
    .unwrap();
    let task_config = TaskConfig {
        file_name: "input.json".to_string(),
        template_config: Some("测试模板".to_string()),
        translate_type: TranslateType::Kv,
        progress: 0.0,
        replaces: Default::default(),
        state: TaskState::Pause,
    };
    save_json(&task_dir.join("配置文件.json"), &task_config).unwrap();

    let bundle = ai_translator::engine::load_template_bundle(&paths, "测试模板").unwrap();
    let job = TaskJob {
        dic_name: dic.to_string(),
        file_name: "input.json".to_string(),
        translate_type: TranslateType::Kv,
        template: bundle.config,
        replaces: bundle.replaces,
        example: bundle.example,
        clean_rule: bundle.clean_rule,
        verification_rule: bundle.verification_rule,
        communicator: communicator(&server),
        translate_failed_again: false,
        translate_failed_times: 0,
        disable_thinking: false,
        max_workers: 4,
    };
    let (tx, rx) = async_channel::unbounded();
    let engine = Engine::new(paths.clone(), tx);
    engine.start_task(job);
    let (outcome, logs) = wait_for_finish(&rx, dic);
    assert_eq!(outcome, TaskOutcome::Completed, "日志:\n{}", logs.join("\n"));

    // 4 条合并为 1 批：编号响应被截断不匹配 → 拆成 2+2 两批成功 = 3 个请求；
    // 旧逻辑整批降级为逐条需要 5 个请求。
    assert_eq!(
        server.requests().len(),
        3,
        "应通过拆批恢复而不是整批逐条降级，日志:\n{}",
        logs.join("\n")
    );
    assert!(
        logs.iter().any(|line| line.contains("拆分为两批重试")),
        "应记录拆批日志，日志:\n{}",
        logs.join("\n")
    );

    // 批量请求应使用编号输入与编号输出指令，且不带空行停止符
    let requests = server.requests();
    let first_body: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
    let first_user = last_user_content(&first_body);
    assert!(
        first_user.contains("严格按编号输出"),
        "批量请求应要求编号输出: {first_user}"
    );
    assert!(
        first_user.contains("1. こんにちは") && first_user.contains("4. Hello"),
        "批量请求应带编号列表: {first_user}"
    );
    let stops = first_body["stop"].as_array().unwrap();
    assert!(
        !stops.iter().any(|s| s == "\n\n"),
        "批量请求不应使用空行停止符: {stops:?}"
    );

    let successful: StrMap = ai_translator::persist::load_json(
        &paths.data_file(dic, TranslateType::Kv, GenerateFileType::Successful),
    )
    .unwrap();
    assert_eq!(successful.get("こんにちは").map(String::as_str), Some("你好"));
    assert_eq!(successful.get("さようなら").map(String::as_str), Some("再见"));
    assert_eq!(successful.get("ありがとう").map(String::as_str), Some("谢谢"));
    assert_eq!(successful.get("Hello").map(String::as_str), Some("你好世界"));
    let _ = fs::remove_dir_all(paths.base());
}
