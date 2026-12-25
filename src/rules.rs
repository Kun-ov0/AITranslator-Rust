use std::collections::HashSet;
use std::fs;
use std::path::Path;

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
}
