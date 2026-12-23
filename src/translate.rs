//! Translation backends. Bing (web translator endpoint) first, MyMemory as fallback.
//! Single English words also get a Youdao dictionary lookup.

use serde_json::Value;

pub const MAX_CHARS: usize = 5000;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct Translation {
    pub text: String,
    /// e.g. "英 → 中"
    pub direction: String,
    /// Dictionary details for single words: phonetic and definitions.
    pub phonetic: Option<String>,
    pub definitions: Vec<(String, String)>,
    pub engine: &'static str,
}

/// True if the text is mostly Chinese, in which case we translate to English.
pub fn is_chinese(s: &str) -> bool {
    let (mut cjk, mut latin) = (0, 0);
    for c in s.chars() {
        if ('\u{4e00}'..='\u{9fff}').contains(&c) {
            cjk += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    cjk > 0 && cjk * 2 >= latin
}

fn is_single_word(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.len() <= 40
        && s.chars()
            .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '\'')
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36")
        .build()
        .into()
}

struct BingSession {
    agent: ureq::Agent,
    ig: String,
    iid: String,
    key: String,
    token: String,
    created: Instant,
}

static BING: Mutex<Option<BingSession>> = Mutex::new(None);

fn bing_session() -> Result<BingSession, String> {
    let agent = agent();
    let page = agent
        .get("https://cn.bing.com/translator")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let find = |start: &str, end: &str| -> Option<String> {
        let i = page.find(start)? + start.len();
        let j = page[i..].find(end)? + i;
        Some(page[i..j].to_string())
    };
    let ig = find("IG:\"", "\"").ok_or("missing IG")?;
    let iid = find("data-iid=\"", "\"").unwrap_or_else(|| "translator.5023".into());
    let params = find("params_AbusePreventionHelper = [", "]").ok_or("missing token")?;
    let mut parts = params.split(',');
    let key = parts.next().unwrap_or_default().to_string();
    let token = parts
        .next()
        .unwrap_or_default()
        .trim_matches('"')
        .to_string();
    Ok(BingSession {
        agent,
        ig,
        iid,
        key,
        token,
        created: Instant::now(),
    })
}

fn bing(text: &str, to: &str) -> Result<String, String> {
    let mut guard = BING.lock().unwrap();
    // Tokens expire after about an hour; refresh well before that.
    if guard
        .as_ref()
        .is_none_or(|s| s.created.elapsed() > Duration::from_secs(1800))
    {
        *guard = Some(bing_session()?);
    }
    let s = guard.as_ref().unwrap();
    let url = format!(
        "https://cn.bing.com/ttranslatev3?isVertical=1&IG={}&IID={}.1",
        s.ig, s.iid
    );
    let resp = s
        .agent
        .post(&url)
        .send_form([
            ("fromLang", "auto-detect"),
            ("to", to),
            ("text", text),
            ("key", s.key.as_str()),
            ("token", s.token.as_str()),
        ])
        .map_err(|e| e.to_string());
    let v: Value = match resp {
        Ok(mut r) => r.body_mut().read_json().map_err(|e| e.to_string())?,
        Err(e) => {
            *guard = None; // force a fresh session next time
            return Err(e);
        }
    };
    v[0]["translations"][0]["text"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            *guard = None;
            format!("unexpected bing response: {v}")
        })
}

fn mymemory(text: &str, to_chinese: bool) -> Result<String, String> {
    if text.len() > 500 {
        return Err("原文过长，无法使用备用服务".into());
    }
    let pair = if to_chinese { "en|zh-CN" } else { "zh-CN|en" };
    let v: Value = agent()
        .get("https://api.mymemory.translated.net/get")
        .query("q", text)
        .query("langpair", pair)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_json()
        .map_err(|e| e.to_string())?;
    memory_result(&v)
}

fn memory_result(v: &Value) -> Result<String, String> {
    if v["responseStatus"] != 200 && v["responseStatus"] != "200" || v["quotaFinished"] == true {
        return Err("备用服务暂不可用".into());
    }
    v["responseData"]["translatedText"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| "没有译文".into())
}

/// Youdao dictionary lookup for a single English word: (phonetic, [(pos, meaning)]).
type DictEntry = (Option<String>, Vec<(String, String)>);

fn youdao_dict(word: &str) -> Option<DictEntry> {
    let v: Value = agent()
        .get("https://dict.youdao.com/jsonapi_s")
        .query("doctype", "json")
        .query("jsonversion", "4")
        .query("le", "en")
        .query("q", word)
        .call()
        .ok()?
        .body_mut()
        .read_json()
        .ok()?;
    let w = &v["ec"]["word"];
    let phonetic = w["usphone"]
        .as_str()
        .or(w["ukphone"].as_str())
        .map(|p| format!("/{p}/"));
    let defs: Vec<(String, String)> = w["trs"]
        .as_array()?
        .iter()
        .filter_map(|t| {
            Some((
                t["pos"].as_str().unwrap_or("").to_string(),
                t["tran"].as_str()?.to_string(),
            ))
        })
        .collect();
    (!defs.is_empty()).then_some((phonetic, defs))
}

/// Blocking: call from a worker thread.
pub fn translate(text: &str) -> Result<Translation, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("请先输入或选中要翻译的文字".into());
    }
    if text.chars().count() > MAX_CHARS {
        return Err(format!("一次最多翻译 {MAX_CHARS} 个字符，请缩短原文后重试"));
    }
    let to_chinese = !is_chinese(text);
    let (to, direction) = if to_chinese {
        ("zh-Hans", "英 → 中")
    } else {
        ("en", "中 → 英")
    };

    let mut t = Translation {
        direction: direction.into(),
        ..Default::default()
    };
    if to_chinese
        && is_single_word(text)
        && let Some((phonetic, defs)) = youdao_dict(text)
    {
        t.phonetic = phonetic;
        t.definitions = defs;
    }
    match bing(text, to) {
        Ok(s) => {
            t.text = s;
            t.engine = "Bing";
        }
        Err(_) => match mymemory(text, to_chinese) {
            Ok(s) => {
                t.text = s;
                t.engine = "MyMemory";
            }
            Err(_) if t.definitions.is_empty() => {
                return Err("暂时无法获取译文，请检查网络或稍后重试".into());
            }
            Err(_) => {
                t.text = t.definitions[0]
                    .1
                    .split('；')
                    .next()
                    .unwrap_or_default()
                    .to_string();
                t.engine = "有道词典";
            }
        },
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_language() {
        assert!(is_chinese("你好世界"));
        assert!(is_chinese("用 Rust 写代码"));
        assert!(!is_chinese("hello world"));
        assert!(!is_chinese("The 中 character"));
    }

    #[test]
    fn rejects_errors_in_place_of_translations() {
        let mut v =
            serde_json::json!({"responseStatus":429,"responseData":{"translatedText":"LIMIT"}});
        assert!(memory_result(&v).is_err());
        v["responseStatus"] = serde_json::json!("200");
        v["responseData"]["translatedText"] = serde_json::json!("你好");
        assert_eq!(memory_result(&v).unwrap(), "你好");
        v["quotaFinished"] = serde_json::json!(true);
        assert!(memory_result(&v).is_err());
        assert!(translate("").is_err());
        assert!(translate(&"界".repeat(MAX_CHARS + 1)).is_err());
    }

    #[test]
    fn single_word() {
        assert!(is_single_word("hello"));
        assert!(is_single_word("well-known"));
        assert!(!is_single_word("hello world"));
    }

    /// Hits the network; run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_translate() {
        let t = translate("The quick brown fox jumps over the lazy dog.").unwrap();
        println!("{t:?}");
        assert!(is_chinese(&t.text));
        let t = translate("今天天气很好").unwrap();
        println!("{t:?}");
        assert!(!is_chinese(&t.text));
        let t = translate("hello").unwrap();
        println!("{t:?}");
        assert!(!t.definitions.is_empty());
    }
}
