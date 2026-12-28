use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::error::AppError;

/// 清理规则：由模板目录中的 .csx 脚本解析得到的原生规则。
///
/// 原版通过 Roslyn 动态执行 C# 脚本；Rust 版本内置解析器识别脚本中的
/// 屏蔽字典与正则列表，并按其语义执行，覆盖随附的全部清理模板。
#[derive(Debug, Clone)]
pub enum CleanRule {
    /// 不清理，原样保留所有字符串。
    PassThrough,
    /// 过滤：屏蔽字典 + 正则列表（true=匹配则丢弃，false=不匹配则丢弃）。
    Filter {
        blocked: HashSet<String>,
        regexes: Vec<(Regex, bool)>,
    },
}

impl CleanRule {
    pub fn load(path: &Path) -> Result<Self, AppError> {
        let text = fs::read_to_string(path)
            .map_err(|_| AppError::file_load(format!("清理模板文件[{}]无法读取", path.display())))?;
        Ok(Self::parse(&text))
    }

    pub fn parse(script: &str) -> Self {
        if script.contains("return Strs") {
            return Self::PassThrough;
        }

        let blocked = parse_blocked_strings(script);
        let regexes = parse_regex_entries(script);

        if blocked.is_empty() && regexes.is_empty() {
            return Self::PassThrough;
        }
        Self::Filter { blocked, regexes }
    }

    /// 返回需要保留的字符串列表（保持原有顺序）。
    pub fn keep(&self, strs: &[String]) -> Vec<String> {
        match self {
            Self::PassThrough => strs.to_vec(),
            Self::Filter { blocked, regexes } => {
                let mut output = Vec::new();
                for s in strs {
                    if blocked.contains(s) {
                        continue;
                    }
                    let mut need_add = true;
                    for (regex, reverse) in regexes {
                        let mut result = regex.is_match(s);
                        if !reverse {
                            result = !result;
                        }
                        if result {
                            need_add = false;
                            break;
                        }
                    }
                    if need_add {
                        output.push(s.clone());
                    }
                }
                output
            }
        }
    }
}

/// 结果校验规则：由校验 .csx 脚本解析得到。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationRule {
    /// 不校验。
    None,
    /// 译文长度超过原文 max_extra 个字符视为模型退化。
    TextLength { max_extra: usize },
    /// 字幕校验：非空、与原文不同、长度不超过原文 + 50。
    Subtitle,
    /// 游戏文本校验：长度不超过原文 + 30、相似度不超过 90、可选禁止残留日文。
    Game { japanese: bool },
}

impl VerificationRule {
    pub fn load(path: &Path) -> Result<Self, AppError> {
        let text = fs::read_to_string(path)
            .map_err(|_| AppError::file_load(format!("校验规则模板文件[{}]无法读取", path.display())))?;
        Ok(Self::parse(&text))
    }

    pub fn parse(script: &str) -> Self {
        if script.contains("CalculateSimilarity") {
            return Self::Game {
                japanese: script.contains("japanesePattern"),
            };
        }
        if script.contains("Translated.Length == 0") || script.contains("返回的翻译结果为空") {
            return Self::Subtitle;
        }
        for extra in [100usize, 50, 30] {
            if script.contains(&format!("Untranslated.Length + {extra}")) {
                return Self::TextLength { max_extra: extra };
            }
        }
        Self::None
    }

    /// 校验译文，返回 Err(原因) 表示不通过。
    pub fn check(&self, source: &str, translated: &str) -> Result<(), String> {
        let source_len = source.chars().count();
        let translated_len = translated.chars().count();
        match self {
            Self::None => Ok(()),
            Self::TextLength { max_extra } => {
                if translated_len > source_len + max_extra {
                    Err("返回结果长度过长，怀疑模型退化".to_string())
                } else {
                    Ok(())
                }
            }
            Self::Subtitle => {
                if translated_len == 0 {
                    return Err("返回的翻译结果为空".to_string());
                }
                if translated == source {
                    return Err("返回的翻译结果和原文本一致".to_string());
                }
                if translated_len > source_len + 50 {
                    return Err("返回结果长度过长，怀疑模型退化".to_string());
                }
                Ok(())
            }
            Self::Game { japanese } => {
                if translated_len > source_len + 30 {
                    return Err("返回结果长度过长，怀疑模型退化".to_string());
                }
                if *japanese && contains_japanese(translated) {
                    return Err("翻译包含日文".to_string());
                }
                if similarity(source, translated) > 90.0 {
                    return Err("翻译相似度过高".to_string());
                }
                Ok(())
            }
        }
    }
}

fn contains_japanese(text: &str) -> bool {
    text.chars().any(|c| {
        let c = c as u32;
        (0x3040..=0x309F).contains(&c)
            || (0x30A0..=0x30FA).contains(&c)
            || (0x30FD..=0x30FF).contains(&c)
            || (0xFF66..=0xFF9F).contains(&c)
    })
}

/// 与 C# 脚本一致的相似度：1 - 编辑距离 / 最长长度，百分比。
pub fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (long, short) = if a.len() < b.len() { (b, a) } else { (a, b) };
    if short.is_empty() {
        return if long.is_empty() { 100.0 } else { 0.0 };
    }
    let mut previous: Vec<usize> = (0..=short.len()).collect();
    for (i, ca) in long.iter().enumerate() {
        let mut current = vec![0usize; short.len() + 1];
        current[0] = i + 1;
        for (j, cb) in short.iter().enumerate() {
            let insertions = previous[j + 1] + 1;
            let deletions = current[j] + 1;
            let substitutions = previous[j] + usize::from(ca != cb);
            current[j + 1] = insertions.min(deletions).min(substitutions);
        }
        previous = current;
    }
    let distance = previous[short.len()];
    let max_len = long.len().max(short.len()) as f64;
    (1.0 - distance as f64 / max_len) * 100.0
}

/// 全角/半角等 Unicode 兼容性标准化（对应 C# Normalize(FormKC)）。
pub fn normalize_nfkc(text: &str) -> String {
    text.nfkc().collect()
}

fn parse_blocked_strings(script: &str) -> HashSet<String> {
    let pattern = Regex::new(r#"(?s)\{\s*"((?:[^"\\]|\\.)*)"\s*,\s*null\s*\}"#).expect("valid regex");
    let mut set = HashSet::new();
    for caps in pattern.captures_iter(script) {
        if let Some(m) = caps.get(1) {
            set.insert(unescape_cs(m.as_str()));
        }
    }
    set
}

fn parse_regex_entries(script: &str) -> Vec<(Regex, bool)> {
    let pattern = Regex::new(r#"(?s)new\s+Regex\(\s*@"((?:[^"]|"")*)"\s*\)\s*,\s*(true|false)"#)
        .expect("valid regex");
    let mut list = Vec::new();
    for caps in pattern.captures_iter(script) {
        let raw = caps.get(1).map(|m| m.as_str()).unwrap_or_default().replace("\"\"", "\"");
        let reverse = caps.get(2).map(|m| m.as_str()) == Some("true");
        let converted = convert_cs_regex(&raw);
        if let Ok(re) = Regex::new(&converted) {
            list.push((re, reverse));
        }
    }
    list
}

/// 将 C# 正则中的 `\uXXXX` 转为 Rust regex 的 `\x{XXXX}`。
fn convert_cs_regex(pattern: &str) -> String {
    let re = Regex::new(r"\\u([0-9a-fA-F]{4})").expect("valid regex");
    re.replace_all(pattern, |caps: &regex::Captures| {
        format!(r"\x{{{}}}", &caps[1])
    })
    .into_owned()
}

fn unescape_cs(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('a') => out.push('\x07'),
            Some('b') => out.push('\x08'),
            Some('f') => out.push('\x0C'),
            Some('v') => out.push('\x0B'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

// ===== 免翻译文本识别（移植自参考项目 MTool-Translator） =====

static RE_NUM_COLON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,3}\s*[:：．.、]\s*\S").unwrap());
static RE_FILE_EXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(png|jpg|jpeg|gif|bmp|webp|svg|ico|mp3|wav|ogg|flac|aac|mp4|avi|mkv|mov|wmv|flv|json|xml|txt|csv|py|lua|js|ts|html|css|php|java|c|cpp|h|hpp|cs|go|rs|rb|pl|sh|bat|ps1|exe|dll|so|dylib|bin|dat|db|sqlite|zip|rar|7z|tar|gz|bz2|xz|pdf|doc|docx|xls|xlsx|ppt|pptx|odt|ods|odp|epub|mobi|azw3|ttf|otf|woff|woff2|eot)$").unwrap()
});
static RE_HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-fA-F0-9]+$").unwrap());
static RE_HEX_H: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-fA-F0-9h]+$").unwrap());
static RE_PH_ANY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{[^}]*\}|%[sdif]|%[a-zA-Z_][a-zA-Z0-9_]*%|\$[a-zA-Z_]").unwrap());
static RE_PH_STRIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{[^}]*\}|%[sdif][a-zA-Z_]*|%[a-zA-Z_][a-zA-Z0-9_]*%|\$[a-zA-Z_]+").unwrap()
});
static RE_CODE_IDENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9_]*$").unwrap());
static RE_CAPS_DIGITS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{1,6}\d{0,4}$").unwrap());
static RE_KANA_2: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\u{3040}-\u{30ff}]{2,}").unwrap());
static RE_ALNUM_LOWER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]{1,6}\d{1,3}$").unwrap());
static RE_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[vV]\s*\d+(\.\d+)*$").unwrap());
static RE_DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^[\w-]+(\.[\w-]+)*\.(com|org|net|io|cn|jp|site|dev|me|info|co|tv|edu|gov|xyz|top|app|gg|link|online|shop|club|blog|ai)["']?$"#).unwrap()
});
static RE_DOTTED_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z_]\w*(\.[A-Za-z_]\w*)+\s*\(").unwrap());
static RE_CAMEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[a-z][A-Z][A-Za-z0-9]*").unwrap());
static RE_NUM_LOWER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{1,3}[a-z]{1,2}$").unwrap());
static RE_LOWER_DASH_DIGIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]{1,5}[-_]\d{1,3}$").unwrap());
static RE_SINGLE_COLON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z]:$").unwrap());
static RE_HEX_COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{3,8}$").unwrap());
static RE_PAREN_NUM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[（(]\d+[a-zA-Z]*[)）]").unwrap());
static RE_CSS_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+(\.\d+)?(px|em|rem|%|vh|vw|pt|ms)(\s|$)").unwrap());
static RE_CSS_RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[.#\w\-\[][^{}]*\{[^{}]*:[^{}]*\}").unwrap());
static RE_CSS_CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[.#][\w-]+$").unwrap());
static RE_ATTR_SEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\[[\w-]+(=[\w'"]+)?\]"#).unwrap());
static RE_CODE_NOISE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\w+_\w+|[a-z][A-Z]\w*").unwrap());

fn is_kanji(c: char) -> bool {
    (0x4E00..=0x9FFF).contains(&(c as u32))
}

fn is_kana(c: char) -> bool {
    (0x3040..=0x30FF).contains(&(c as u32))
}

fn is_katakana(c: char) -> bool {
    (0x30A0..=0x30FF).contains(&(c as u32))
}

fn is_hangul(c: char) -> bool {
    (0xAC00..=0xD7AF).contains(&(c as u32))
}

/// 包含 ASCII 字母、中日韩文字、假名或谚文之一。
fn has_letter_or_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_ascii_alphabetic() || is_kanji(c) || is_kana(c) || is_hangul(c))
}

/// 包含中日韩文字、假名或谚文之一。
fn has_cjk_kana_hangul(text: &str) -> bool {
    text.chars().any(|c| is_kanji(c) || is_kana(c) || is_hangul(c))
}

/// 包含小写字母或中日韩文字/假名/谚文之一。
fn has_lower_or_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_ascii_lowercase() || is_kanji(c) || is_kana(c) || is_hangul(c))
}

fn contains_rule0_symbol(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c,
            '?' | '@'
                | '#'
                | '$'
                | '%'
                | '^'
                | '&'
                | '*'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '~'
                | '|'
                | ';'
                | ','
                | '_'
                | ':'
                | '.'
                | '`'
                | '\\'
                | '+'
                | '/'
                | '-'
        )
    })
}

fn contains_non_ascii_non_cjk(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_ascii() && !is_kanji(c) && !is_kana(c))
}

/// 纯日文短句（假名/汉字 + 日文标点/全角符号），不应按乱码跳过。
fn is_pure_japanese_sentence(text: &str) -> bool {
    text.chars().all(|c| {
        let v = c as u32;
        is_kana(c)
            || is_kanji(c)
            || (0x3000..=0x303F).contains(&v)
            || (0xFF01..=0xFF5E).contains(&v)
            || (0x2010..=0x2015).contains(&v)
            || v == 0x2026
            || c == ' '
    })
}

/// 被括号/符号整体包裹的短标签（如 `(0)`、`[1]`、`{name}`、`%s`、`<b>`）。
fn is_wrapped_label(t: &str) -> bool {
    let chars: Vec<char> = t.chars().collect();
    if chars.len() < 2 {
        return false;
    }
    let first = chars[0];
    let last = chars[chars.len() - 1];
    if !matches!(first, '(' | '{' | '<' | '[' | '%' | '$') {
        return false;
    }
    if !matches!(last, ')' | '}' | '>' | ']' | '%') {
        return false;
    }
    let inner = &chars[1..chars.len() - 1];
    if inner
        .iter()
        .any(|c| c.is_ascii_alphabetic() || is_kanji(*c) || is_kana(*c))
    {
        // 括号内是真实文字（如 (sigh) / (笑)）需要翻译，不按占位符跳过。
        return false;
    }
    !inner
        .iter()
        .any(|c| matches!(c, ')' | '}' | '>' | ']'))
}

/// 全小写点分标识符（如 nw.gui）：各段至少两个字符，仅含小写字母/下划线。
fn is_lower_dotted_ident(t: &str) -> bool {
    if t.chars().count() > 20 || t.chars().any(char::is_whitespace) || !t.contains('.') {
        return false;
    }
    let mut segments = 0usize;
    for seg in t.split('.') {
        if seg.len() < 2
            || !seg
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == '_')
        {
            return false;
        }
        segments += 1;
    }
    segments >= 2
}

/// 判断文本是否不需要翻译（纯数字/路径/URL/占位符/代码标识符等），是则返回 true。
/// 参考项目该规则用于在进入翻译队列前直接保留原文，避免把编号、路径、代码标签送去模型。
pub fn should_skip_translation(text: &str) -> bool {
    if text.trim().is_empty() {
        return true;
    }
    let t = text.trim();
    let char_len = t.chars().count();

    // 0. 短中文乱码：CJK/假名 ≤2 且长度≤20 且含符号/杂项字符；
    //    要求确实存在 CJK/假名，避免误伤英文短句（参考项目规则在纯英文上会跳过带标点的短句）。
    let cjk_kana = t.chars().filter(|c| is_kanji(*c) || is_kana(*c)).count();
    if cjk_kana > 0
        && cjk_kana <= 2
        && char_len <= 20
        && (contains_rule0_symbol(t) || contains_non_ascii_non_cjk(t))
        && !is_pure_japanese_sentence(t)
    {
        return true;
    }
    // 1. 路径/文件：包含 / 且不含空格和中文，或以常见扩展名结尾
    if t.contains('/') && !t.contains(' ') && !has_cjk_kana_hangul(t) {
        return true;
    }
    if t.contains('/') && !t.contains(' ') && char_len <= 40 {
        return true;
    }
    if RE_NUM_COLON.is_match(t) && char_len <= 30 {
        return true;
    }
    if RE_FILE_EXT.is_match(t) {
        return true;
    }
    // 2. URL / 域名（含末尾引号残留的域名，如 sumrndm.site"）
    if t.contains("://") || t.starts_with("www.") || t.eq_ignore_ascii_case("www") {
        return true;
    }
    if !has_cjk_kana_hangul(t) && !t.chars().any(char::is_whitespace) && RE_DOMAIN.is_match(t) {
        return true;
    }
    // 3. 邮箱
    if t.contains('@') && t.contains('.') && !t.contains(' ') {
        return true;
    }
    // 4. 纯数字/坐标/十六进制/纯符号
    if !has_letter_or_cjk(t) {
        return true;
    }
    if char_len > 15 && (RE_HEX.is_match(t) || RE_HEX_H.is_match(t)) {
        return true;
    }
    // 5. 占位符：剥离后没有真实文字才跳过（带真实内容的对话仍需翻译）
    if t.contains("PHX") {
        return true;
    }
    if RE_PH_ANY.is_match(t) {
        let left = RE_PH_STRIP.replace_all(t, "");
        let left = left.trim();
        if left.is_empty() || !has_letter_or_cjk(left) {
            return true;
        }
    }
    if is_wrapped_label(t) {
        return true;
    }
    // 7. 代码标识符/变量名：含下划线或驼峰式英文+数字
    if !has_cjk_kana_hangul(t) && RE_CODE_IDENT.is_match(t) {
        let has_upper_after_first = t.chars().skip(1).any(|c| c.is_ascii_uppercase());
        if t.contains('_') || has_upper_after_first {
            return true;
        }
    }
    // 8. 全大写缩写+数字：OP / HP / LV1 / MT15 / UI
    if !has_lower_or_cjk(t) && RE_CAPS_DIGITS.is_match(t) {
        return true;
    }
    // 9. 特殊符号开头的短标签（含假名的要翻译）
    if char_len <= 12 {
        if let Some(first) = t.chars().next() {
            if "※★◆○●◎×☆♯♭♪→←↑↓＋+".contains(first) && !t.chars().any(is_kana) {
                return true;
            }
        }
    }
    // 10. 汉字 + 末尾单个片假名的短词（如 衣服ア）
    if char_len <= 6 && t.chars().any(is_kanji) {
        let kanas: Vec<char> = t.chars().filter(|c| is_kana(*c)).collect();
        if kanas.len() == 1 && t.ends_with(kanas[0]) && is_katakana(kanas[0]) {
            return true;
        }
    }
    // 11. 日文引号包裹的短词（无假名才跳过）
    if char_len <= 12 && t.starts_with('「') && !t.chars().any(is_kana) {
        return true;
    }
    // 12. 状态增减/数值标签：含 + 或 (数字) 的短文本
    if char_len <= 15
        && !RE_KANA_2.is_match(t)
        && (t.contains('+') || RE_PAREN_NUM.is_match(t))
    {
        return true;
    }
    // 13. 短字母数字标识符（如 ni3 / ni1 / 4a / nna-1 等资源名、变量名），无需翻译
    if !has_cjk_kana_hangul(t)
        && !t.contains(' ')
        && (RE_ALNUM_LOWER.is_match(t)
            || RE_NUM_LOWER.is_match(t)
            || RE_LOWER_DASH_DIGIT.is_match(t))
    {
        return true;
    }
    // 16. 短小的逗号分隔代码片段（如 GLSL 的 xy, 0）：含数字且字母片段都很短
    if !has_cjk_kana_hangul(t) && t.contains(',') && char_len <= 20 {
        let has_digit = t.chars().any(|c| c.is_ascii_digit());
        let has_alpha = t.chars().any(|c| c.is_ascii_alphabetic());
        let alpha_tokens_short = t
            .split(|c: char| !c.is_ascii_alphabetic())
            .filter(|s| !s.is_empty())
            .all(|s| s.len() <= 2);
        if has_digit && has_alpha && alpha_tokens_short {
            return true;
        }
    }
    // 18. 代码语句/公式片段（RPG Maker 伤害公式、JS 语句等）
    if !has_cjk_kana_hangul(t) {
        let code_markers = [
            "$game", "$data", "Math.", "=>", "prototype", "document.", "window.", ".mhp", ".mdf",
            ".atk", ".def", ".agi", ".luk", ".hp", ".mp", ".rgb", ".rgba", "vec2(", "vec3(",
            "vec4(", "vec2 ", "vec3 ", "vec4 ", "varying vec", "varying float", "uniform vec",
            "uniform float", "uniform sampler", "uniform mat", "attribute vec", "attribute float",
            "texture2D", "gl_Position", "gl_FragColor", "gl_PointSize", "void main", "@font-face",
            "clamp(", "smoothstep(", "-webkit-", "-moz-",
        ];
        let decl_like = (t.starts_with("var ")
            || t.starts_with("let ")
            || t.starts_with("const "))
            && (t.contains('=') || t.contains(';') || t.contains('('));
        let starts_code = decl_like
            || t.starts_with("function ")
            || t.starts_with("if (")
            || t.starts_with("for (")
            || t.starts_with("while (")
            || (t.starts_with("return ")
                && (t.contains(';') || t.contains('(') || t.contains('=')));
        if starts_code || code_markers.iter().any(|m| t.contains(m)) {
            return true;
        }
        // 以 ");" / ") {" 结尾的语句片段（如 ctivate(178,true); / Mabel - Fence-3-Beg');）
        if t.ends_with(");") || t.ends_with(") {") || t.ends_with("){") {
            return true;
        }
        // 驼峰标识符 + 代码运算符（如 spriteIndex=1 / lumaNW + lumaNE)）
        if RE_CAMEL.is_match(t)
            && (t.contains('=') || t.contains(';') || t.contains('(') || t.contains('*') || t.contains("+ "))
        {
            return true;
        }
        // 点号调用（如 gameSwitches.value(33) / Galv.CACHE.load('pictures）
        if RE_DOTTED_CALL.is_match(t) {
            return true;
        }
        // CSS 声明片段（如 @font-face { font-family:）与尺寸值（如 1px 1px 0 #222）
        if RE_CSS_RULE.is_match(t) || RE_CSS_VALUE.is_match(t) {
            return true;
        }
        // 赋值语句（如 blendMode = 1 / Anna = 3）
        if char_len <= 40
            && t.contains(" = ")
            && (t.chars().any(|c| c.is_ascii_digit())
                || t.chars().skip(1).any(|c| c.is_ascii_uppercase())
                || t.contains('.'))
        {
            return true;
        }
        // 含运算符的短公式（字母片段都很短，如 x > 720 / tk * 2 - b.def * 2）
        if char_len <= 40
            && t.chars()
                .any(|c| matches!(c, '*' | '=' | '<' | '>' | '+'))
            && t.chars().any(|c| c.is_ascii_digit() || c == '.')
            && t.split(|c: char| !c.is_ascii_alphabetic())
                .filter(|s| !s.is_empty())
                .all(|s| s.len() <= 4)
        {
            return true;
        }
        // 含分号的短代码片段（如 8; i / value = value;）
        if char_len <= 20 && t.contains(';') {
            let has_digit = t.chars().any(|c| c.is_ascii_digit());
            let alpha_tokens: Vec<&str> = t
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|s| !s.is_empty())
                .collect();
            if has_digit && alpha_tokens.iter().all(|s| s.len() <= 2) {
                return true;
            }
            if t.contains('=') && alpha_tokens.iter().all(|s| s.len() <= 6) {
                return true;
            }
        }
        // 控制台格式化片段（如 ✰  %c  %c  http）
        if t.contains("%c") {
            return true;
        }
        // 代码块片段（如 } else { / } catch {）
        if char_len <= 30 && t.contains('{') && t.contains('}') {
            return true;
        }
    }
    // 14. 非字母数字开头的极短符号片段（如 @c / @r / 'D），不构成自然语言
    if !has_cjk_kana_hangul(t) && char_len <= 4 {
        if let Some(first) = t.chars().next() {
            if !first.is_alphanumeric() {
                return true;
            }
        }
    }
    // 15. 点分标识符（如 Galv.PIC / Galv.QUEST.complete / nw.gui），插件命名空间/资源名不翻译
    if !has_cjk_kana_hangul(t) && !t.chars().any(char::is_whitespace) && t.contains('.') {
        let segments: Vec<&str> = t.split('.').collect();
        if segments.iter().all(|seg| {
            !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
        }) && segments.iter().any(|seg| {
            let all_upper = seg.len() >= 2 && seg.chars().all(|c| c.is_ascii_uppercase());
            all_upper || seg.chars().any(|c| c.is_ascii_digit() || c == '_')
        }) {
            return true;
        }
        if is_lower_dotted_ident(t) {
            return true;
        }
    }
    // 17. 短小的无空格代码/符号片段（如 ).xy; / xy; / mv) / X: / fffbe6）
    if !has_cjk_kana_hangul(t) {
        if RE_SINGLE_COLON.is_match(t) || RE_VERSION.is_match(t) {
            return true;
        }
        // 长随机字母数字串（哈希/ID，如 2h303737332c3834316139261f1g252029）
        if char_len >= 12
            && !t.chars().any(char::is_whitespace)
            && t.chars().all(|c| c.is_ascii_alphanumeric())
            && t.chars().any(|c| c.is_ascii_digit())
        {
            return true;
        }
        // 全大写多段标签（如 HJ - HJ / BJ - BJ / HJ 1）
        if !has_lower_or_cjk(t)
            && char_len <= 20
            && t.chars().any(|c| c.is_ascii_alphabetic())
            && t.chars().any(|c| c == ' ' || c == '-' || c == '_')
            && t.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ' || c == '-' || c == '_')
        {
            return true;
        }
        // 无空格且含破折号（en/em dash）的短标签，如 NGH–nnn
        if !t.chars().any(char::is_whitespace)
            && t.chars().any(|c| c == '–' || c == '—')
        {
            return true;
        }
        if RE_HEX_COLOR.is_match(t) && t.chars().any(|c| c.is_ascii_digit()) {
            return true;
        }
        if char_len <= 12 && !t.chars().any(char::is_whitespace) {
            let starts_closer =
                t.starts_with(')') || t.starts_with('}') || t.starts_with(']');
            let has_code_punct = t.contains(';')
                || t.contains('{')
                || t.contains('}')
                || t.contains('=');
            let short_call_end = t.ends_with(')')
                && char_len <= 5
                && t.chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && t[..t.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
            if starts_closer || has_code_punct || short_call_end {
                return true;
            }
        }
        // 符号前缀的音效/资源标识（如 !ground76 / !Idle-Kate1）：无空格，其余部分为字母数字/连字符且同时含字母和数字
        if char_len <= 20 && !t.chars().any(char::is_whitespace) {
            let mut chars = t.chars();
            if let Some(first) = chars.next() {
                if !first.is_alphanumeric() {
                    let rest: String = chars.collect();
                    if rest
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                        && rest.chars().any(|c| c.is_ascii_digit())
                        && rest.chars().any(|c| c.is_ascii_alphabetic())
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// 是否为短标签/专有名词类文本（不超过 20 字符、最多两个词、无句末/句中标点）。
/// 这类文本模型原样返回（如 Python / 1D / Twitch-78）时保留原文即可，不应判为翻译失败。
pub fn is_short_label(text: &str) -> bool {
    let t = text.trim();
    let char_len = t.chars().count();
    if char_len == 0 || char_len > 20 {
        return false;
    }
    if t.split_whitespace().count() > 2 {
        return false;
    }
    !t.chars()
        .any(|c| matches!(c, '.' | '!' | '?' | ',' | ';' | ':'))
}

/// 判断文本是否为代码/样式/着色器/乱码等非自然语言内容。
/// 这类文本模型原样返回属预期，不应判为翻译失败并反复重试。
pub fn is_code_or_noise(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let has_cjk = t.chars().any(|c| is_kanji(c) || is_kana(c));
    let char_len = t.chars().count();
    if char_len <= 1 && !has_cjk {
        return true;
    }
    let low: String = t.chars().take(400).collect();
    let shader_kws = [
        "vec2 ", "vec3 ", "vec4 ", "mat2 ", "mat3 ", "mat4 ", "uniform ", "attribute ",
        "varying ", "#ifdef", "#ifndef", "#if ", "#endif", "#define", "#include", "void main",
        "texture2D", "textureCube", "textureLod", "gl_", "float4", "half4", "sampler",
        "morphTarget", "bindMatrix", "envMap", "USE_", "perturbNormal",
    ];
    if shader_kws.iter().any(|kw| t.contains(kw) || low.contains(kw)) {
        return true;
    }
    let web_kws = [
        "<script", "</div", "</span", "<img", "onclick=", "style=\"", "!important",
        "querySelector", "getElementById", "addEventListener", "function(", "typeof ",
        "data-src", "data-event", ":not(", ":last-child", ":first-child",
        "getBoundingClientRect", ".jpg", ".png", ".ogg", ".wav", ".webm", "-webkit-", "-moz-",
    ];
    if web_kws.iter().any(|kw| t.contains(kw) || low.contains(kw)) {
        return true;
    }
    if RE_CSS_RULE.is_match(t) || RE_CSS_VALUE.is_match(t) {
        return true;
    }
    if !has_cjk && is_lower_dotted_ident(t) {
        return true;
    }
    if !has_cjk && RE_CSS_CLASS.is_match(t) {
        return true;
    }
    if !has_cjk && RE_ATTR_SEL.is_match(t) {
        return true;
    }
    if !has_cjk && RE_CODE_NOISE.is_match(t) {
        return true;
    }
    if !has_cjk {
        let sym = t
            .chars()
            .filter(|c| "{}();=<>+*/|&[]:#,".contains(*c))
            .count();
        let letters = t.chars().filter(|c| c.is_alphabetic()).count();
        let threshold = 3.max((char_len as f64 * 0.12) as usize);
        if letters >= 3 && sym >= threshold {
            return true;
        }
    }
    let weird = t
        .chars()
        .filter(|c| {
            let v = *c as u32;
            (0x0100..=0x024F).contains(&v)
                || (0x0370..=0x04FF).contains(&v)
                || (0x1D00..=0x1D7F).contains(&v)
                || (0x2C60..=0x2C7F).contains(&v)
        })
        .count();
    if weird >= 1 {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_clean_keeps_japanese_only() {
        let script = r#"
            Dictionary<Regex, bool> regexes = new Dictionary<Regex, bool>()
            {
                {new Regex(@"^\d+$"), true },
                {new Regex(@"[\u3040-\u3096\u30A0-\u30FF\u4E00-\u9FFF\u31F0-\u31FF]+"), false }
            };
            List<string> output = new List<string>();
            foreach (var Str in Strs) { }
            return output;
        "#;
        let rule = CleanRule::parse(script);
        let input = vec![
            "12345".to_string(),
            "こんにちは".to_string(),
            "hello".to_string(),
            "漢字".to_string(),
        ];
        let kept = rule.keep(&input);
        assert_eq!(kept, vec!["こんにちは".to_string(), "漢字".to_string()]);
    }

    #[test]
    fn passthrough_rule() {
        let rule = CleanRule::parse("return Strs;");
        let input = vec!["a".to_string(), "b".to_string()];
        assert_eq!(rule.keep(&input), input);
    }

    #[test]
    fn verification_rules_detected() {
        assert_eq!(VerificationRule::parse("return (true, string.Empty);"), VerificationRule::None);
        assert_eq!(
            VerificationRule::parse("if (Translated.Length > Untranslated.Length + 100) return (false, \"x\");"),
            VerificationRule::TextLength { max_extra: 100 }
        );
        assert_eq!(
            VerificationRule::parse("if (Translated.Length == 0) return (false, \"x\");"),
            VerificationRule::Subtitle
        );
        let game = VerificationRule::parse("double CalculateSimilarity(...) {} Regex japanesePattern = ...;");
        assert_eq!(game, VerificationRule::Game { japanese: true });
    }

    #[test]
    fn game_rule_checks() {
        let rule = VerificationRule::Game { japanese: true };
        assert!(rule.check("こんにちは", "你好").is_ok());
        assert!(rule.check("こんにちは", "こんにちは").is_err());
        assert!(rule.check("abc", "abc").is_err());
    }

    #[test]
    fn nfkc_normalizes() {
        assert_eq!(normalize_nfkc("ＡＢＣ１２３"), "ABC123");
    }

    #[test]
    fn skip_translation_filters_noise_but_keeps_dialogue() {
        for text in [
            "EV023",
            "BK",
            "= 30",
            "#16",
            "12345",
            "https://example.com",
            "filename.png",
            "HP",
            "MT_15",
            "※状態",
            "ni3",
            "4a",
            "nna-1",
            "@c",
            "'D",
            "Galv.PIC",
            "xy, 0",
            ").xy;",
            "xy;",
            "mv)",
            "X:",
            "fffbe6",
            "value1",
            "v 1",
            "freesound.org",
            "sumrndm.site\"",
            "atelierrgss.wordpress.com",
            "www",
            "2h303737332c3834316139261f1g252029",
            "HJ - HJ",
            "HJ 1",
            "NGH–nnn",
            "8; i",
            "var flash = (f",
            "x > 720",
            "b.mhp / 2",
            "tk * 2 - b.def * 2",
            "value = value;",
            "✰  %c  %c  http",
            "c.rgb",
            "ctivate(178,true);",
            "Mabel - Fence-3-Beg');",
            "Galv.CACHE.load('pictures",
            "blendMode = 1",
            "vec4 sample = texture2D(uSampler, vTextureCoord);",
            "gl_Position = vec4((projectionMatrix * vec3(aVertexPosition, 1",
            "Anna = 3",
            "varying vec4 vColor;",
            "spriteIndex=1)",
            "lumaNW + lumaNE) - (lumaSW + lumaSE));",
            "'Fish - 1-Menu1-4') {",
            "%blur%",
            "%SPRITE_UNIFORMS%",
            "nw.gui",
            "(-webkit-video-playable-inline)",
            "!ground76",
            "!Idle-Kate1",
            "} else {",
            "1px 1px 0 #222",
            "",
        ] {
            assert!(should_skip_translation(text), "应跳过: {text:?}");
        }
        for text in [
            "こんにちは",
            "What?",
            "Mabel Get Laid - End",
            "Hello, world!",
            "Anna",
            "1D",
            "Mr.Smith",
            "(sigh)",
            "Hi!",
            "Python",
            "I have 2 cats; they are cute",
            "I am 5 years old",
            "let me help you.",
            "let me.",
            "I love my iPhone.",
            "She wore a school uniform today.",
            "Ooh! ~ Oh! ~ Ahh!",
            "I don't know what is she doing but it looks kind of naughty.",
            "えっ？",
        ] {
            assert!(!should_skip_translation(text), "不应跳过: {text:?}");
        }
    }

    #[test]
    fn code_or_noise_detects_scripts() {
        assert!(is_code_or_noise("var mapId = $gameMap.mapId();"));
        assert!(is_code_or_noise("function foo() { return 1; }"));
        assert!(!is_code_or_noise("What?"));
        assert!(!is_code_or_noise("Hello, world!"));
        assert!(!is_code_or_noise("Anna"));
    }
}
