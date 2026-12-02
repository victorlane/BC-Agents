//! Which models each agent CLI offers on this machine, for the new-agent picker. Nothing here sends a prompt:
//! Codex keeps its own list in `<CODEX_HOME>/models_cache.json`; Claude and CodeBuddy answer the SDK
//! `initialize` handshake (`-p --input-format stream-json`) with their model list, and the process is stopped
//! right after. `--setting-sources local` in an empty folder keeps the user's hooks (SessionStart etc.) from running.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use bca::platform::OwnGroup;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
/// CodeBuddy's handshake lists models without efforts; these are the levels its `--help` gives.
const CODEBUDDY_EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Deserialize, Serialize, Debug, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    /// Reasoning levels this model takes; empty when it has none.
    #[serde(default)]
    pub efforts: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct AgentModels {
    pub kind: String,
    pub models: Vec<ModelInfo>,
    pub error: Option<String>,
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// `models_cache.json`: the entries Codex shows (`visibility: "list"`), with their reasoning levels.
pub fn parse_codex(text: &str) -> Result<Vec<ModelInfo>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| crate::trf!("Codex 模型列表读不懂: {e}", "Could not read the Codex model list: {e}"))?;
    let models = v["models"].as_array().ok_or(crate::tr("Codex 模型列表里没有 models", "The Codex model list has no models"))?;
    Ok(models
        .iter()
        .filter(|m| m["visibility"].as_str() == Some("list"))
        .filter_map(|m| {
            Some(ModelInfo {
                id: m["slug"].as_str()?.to_string(),
                label: m["display_name"].as_str().unwrap_or(m["slug"].as_str()?).to_string(),
                efforts: m["supported_reasoning_levels"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|e| e["effort"].as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
            })
        })
        .collect())
}

/// Claude's handshake: `value` is what `--model` takes; "default" is left out (the picker has its own 默认).
pub fn parse_claude(models: &[Value]) -> Vec<ModelInfo> {
    models
        .iter()
        .filter_map(|m| {
            let id = m["value"].as_str()?;
            (id != "default").then(|| ModelInfo {
                id: id.to_string(),
                label: m["displayName"].as_str().unwrap_or(id).to_string(),
                efforts: strs(&m["supportedEffortLevels"]),
            })
        })
        .collect()
}

/// CodeBuddy's handshake: `{id, name}`, where several ids share a name ("Hy4"), so those show their id.
pub fn parse_codebuddy(models: &[Value]) -> Vec<ModelInfo> {
    let name = |m: &Value| m["name"].as_str().map(str::to_string);
    let names: Vec<Option<String>> = models.iter().map(name).collect();
    models
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            let label = match name(m) {
                Some(n) if names.iter().filter(|x| x.as_deref() == Some(n.as_str())).count() == 1 => n,
                _ => id.clone(),
            };
            Some(ModelInfo { id, label, efforts: CODEBUDDY_EFFORTS.iter().map(|e| e.to_string()).collect() })
        })
        .collect()
}

/// Kimi Code keeps the models of the account it logged in with in its config.toml (`[models."<id>"]`, refreshed
/// by Kimi itself). No levels: Kimi Code takes none on the command line (`support_efforts` is for its own /model).
/// The name falls back to `model`, as in Kimi.
pub fn parse_kimi(text: &str) -> Result<Vec<ModelInfo>, String> {
    let table: toml::Table = text.parse().map_err(|e| crate::trf!("Kimi 的 config.toml 读不懂: {e}", "Could not read Kimi's config.toml: {e}"))?;
    let Some(models) = table.get("models").and_then(toml::Value::as_table) else {
        return Ok(Vec::new());
    };
    Ok(models
        .iter()
        .map(|(id, m)| {
            let name = |k: &str| m.get(k).and_then(toml::Value::as_str);
            ModelInfo { id: id.clone(), label: name("display_name").or(name("model")).unwrap_or(id).to_string(), efforts: Vec::new() }
        })
        .collect())
}

/// agy 1.5.2 emits one tab-separated ID/display-name pair per line. The CLI itself owns this catalog.
pub fn parse_antigravity(text: &str) -> Result<Vec<ModelInfo>, String> {
    let mut models = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (id, label) = line.split_once('\t').ok_or(crate::tr("Antigravity 模型列表格式无效", "Invalid Antigravity model list"))?;
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || "._-/".contains(c)) || label.trim().is_empty() {
            return Err(crate::tr("Antigravity 模型列表格式无效", "Invalid Antigravity model list").into());
        }
        models.push(ModelInfo { id: id.into(), label: label.trim().into(),
            efforts: ["low", "medium", "high", "xhigh", "max"].iter().map(|e| e.to_string()).collect() });
    }
    if models.is_empty() { return Err(crate::tr("Antigravity 暂无可用模型", "Antigravity has no models available yet").into()); }
    Ok(models)
}

fn kimi_config_path() -> PathBuf {
    match std::env::var("KIMI_CODE_HOME").ok().filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".kimi-code"),
    }
    .join("config.toml")
}

/// The `models` array from the first `control_response` line.
pub fn handshake_models(line: &str) -> Option<Result<Vec<Value>, String>> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if v["type"] != "control_response" {
        return None;
    }
    let resp = &v["response"];
    Some(match resp["subtype"].as_str() {
        Some("success") => Ok(resp["response"]["models"].as_array().cloned().unwrap_or_default()),
        _ => Err(crate::trf!("握手失败: {}", "Handshake failed: {}", resp["error"].as_str().unwrap_or(crate::tr("没有说明", "no reason given")))),
    })
}

/// Runs `cli` just long enough to answer `initialize`, in an empty folder so no project settings apply.
fn probe(cli: &str, dir: &Path) -> Result<Vec<Value>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create {} failed: {e}", dir.display()))?;
    let mut child = bca::platform::command(cli)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--setting-sources", "local"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Its own process group, so whatever it starts is killed with it below.
        .with_own_group()
        .spawn()
        .map_err(|e| crate::trf!("{cli} 没能启动: {e}", "{cli} did not start: {e}"))?;
    let request = r#"{"type":"control_request","request_id":"bca-models","request":{"subtype":"initialize"}}"#;
    let wrote = child.stdin.as_mut().map(|s| writeln!(s, "{request}"));
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let Some(out) = stdout else { return };
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(r) = handshake_models(&line) {
                let _ = tx.send(r);
                return;
            }
        }
    });
    let result = match wrote {
        Some(Ok(())) => rx.recv_timeout(PROBE_TIMEOUT).unwrap_or_else(|_| Err(crate::trf!("{cli} 没在 {} 秒内回答", "{cli} did not answer within {} seconds", PROBE_TIMEOUT.as_secs()))),
        _ => Err(crate::trf!("{cli} 的输入写不进去", "Could not write to {cli}'s input")),
    };
    // It would wait for a prompt; nothing more is wanted from it or anything it started.
    bca::subprocess::kill_and_reap(&mut child, true);
    result
}

/// `opencode models`: one `provider/model` per line, from the providers the user's own config and logins set up.
pub fn parse_opencode(text: &str) -> Result<Vec<ModelInfo>, String> {
    let models: Vec<ModelInfo> = text
        .lines()
        .map(str::trim)
        .filter(|l| l.contains('/') && !l.contains(char::is_whitespace))
        .map(|id| ModelInfo { id: id.to_string(), label: id.to_string(), efforts: Vec::new() })
        .collect();
    if models.is_empty() { Err(crate::tr("opencode 没有列出模型", "opencode listed no models").into()) } else { Ok(models) }
}

/// Pi's thinking levels (`--thinking`), offered for models whose `thinking` column says yes.
const PI_EFFORTS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

/// `pi --list-models`: a table `provider  model  context  max-out  thinking  images` of the models it has keys for.
pub fn parse_pi(text: &str) -> Result<Vec<ModelInfo>, String> {
    let models: Vec<ModelInfo> = text
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 6 || cols[0] == "provider" { return None; }
            let id = format!("{}/{}", cols[0], cols[1]);
            let efforts = if cols[4] == "yes" { PI_EFFORTS.map(String::from).to_vec() } else { Vec::new() };
            Some(ModelInfo { label: id.clone(), id, efforts })
        })
        .collect();
    if models.is_empty() { Err(crate::tr("Pi 没有可用的模型", "Pi has no models available").into()) } else { Ok(models) }
}

/// What is kept of a listing; far more than any model list.
const LISTING_LIMIT: usize = 4 * 1024 * 1024;

/// Runs a listing command in `dir` and returns what it printed, giving up after `PROBE_TIMEOUT` (it and
/// everything it started are killed then).
fn listing(command: Command, dir: &Path) -> Result<String, String> {
    listing_within(command, dir, PROBE_TIMEOUT)
}

fn listing_within(mut command: Command, dir: &Path, timeout: Duration) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create {} failed: {e}", dir.display()))?;
    let name = command.get_program().to_string_lossy().into_owned();
    command.current_dir(dir).stdin(Stdio::null());
    let limits = bca::subprocess::Limits { timeout, max_bytes: LISTING_LIMIT, own_group: true };
    let out = bca::subprocess::run(&mut command, &limits).map_err(|e| crate::trf!("{name} 没能启动: {e}", "{name} did not start: {e}"))?;
    if out.timed_out() {
        return Err(crate::trf!("{name} 没在 {} 秒内回答", "{name} did not answer within {} seconds", timeout.as_secs()));
    }
    if out.stdout_truncated {
        return Err(crate::trf!("{name} 的输出超过 {} MiB，没有读取", "{name} printed more than {} MiB; it was not read", LISTING_LIMIT >> 20));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn codex_home() -> PathBuf {
    match std::env::var("CODEX_HOME").ok().filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".codex"),
    }
}

fn entry(kind: &str, r: Result<Vec<ModelInfo>, String>) -> AgentModels {
    match r {
        Ok(models) => AgentModels { kind: kind.to_string(), models, error: None },
        Err(e) => AgentModels { kind: kind.to_string(), models: Vec::new(), error: Some(e) },
    }
}

/// Probe the installed CLIs in parallel; the same account also supplies Antigravity usage.
pub fn collect(scratch: &Path) -> Vec<AgentModels> {
    let antigravity = std::thread::spawn(|| crate::antigravity::read_models().and_then(|text| parse_antigravity(&text)));
    let claude_dir = scratch.join("claude");
    let cb_dir = scratch.join("codebuddy");
    let claude = std::thread::spawn(move || probe("claude", &claude_dir).map(|m| parse_claude(&m)));
    let codebuddy = std::thread::spawn(move || probe("codebuddy", &cb_dir).map(|m| parse_codebuddy(&m)));
    let cache = codex_home().join("models_cache.json");
    let codex = std::fs::read_to_string(&cache).map_err(|e| crate::trf!("读 {} 失败: {e}", "Could not read {}: {e}", cache.display())).and_then(|t| parse_codex(&t));
    let joined = |h: std::thread::JoinHandle<Result<Vec<ModelInfo>, String>>| h.join().unwrap_or_else(|_| Err(crate::tr("探测线程崩了", "The probe thread crashed").to_string()));
    let kimi_file = kimi_config_path();
    let kimi = std::fs::read_to_string(&kimi_file).map_err(|e| crate::trf!("读 {} 失败: {e}", "Could not read {}: {e}", kimi_file.display())).and_then(|t| parse_kimi(&t));
    let stepfun = serde_json::from_str(bca::stepfun::MODELS).map_err(|e| e.to_string());
    let qwen = serde_json::from_str(bca::qwen::MODELS).map_err(|e| e.to_string());
    // An empty OPENCODE_CONFIG_CONTENT keeps opencode from writing a starter ~/.config/opencode/opencode.json.
    let oc_dir = scratch.join("opencode");
    let opencode = std::thread::spawn(move || {
        let mut c = bca::platform::command("opencode");
        c.arg("models").env("OPENCODE_CONFIG_CONTENT", "{}");
        listing(c, &oc_dir).and_then(|t| parse_opencode(&t))
    });
    let pi_dir = scratch.join("pi");
    let pi = std::thread::spawn(move || {
        let mut c = bca::platform::command("pi");
        c.args(["--offline", "--list-models"]);
        listing(c, &pi_dir).and_then(|t| parse_pi(&t))
    });
    vec![entry("claude", joined(claude)), entry("codex", codex), entry("codebuddy", joined(codebuddy)), entry("kimi", kimi), entry("antigravity", joined(antigravity)), entry("stepfun", stepfun), entry("qwen", qwen), entry("opencode", joined(opencode)), entry("pi", joined(pi))]
}

#[cfg(all(test, unix))] // Unix fixtures: fake sh agents, file modes
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn opencode_and_pi_list_provider_slash_model_ids() {
        let oc = parse_opencode("opencode/big-pickle\nanthropic/claude-sonnet-5\nINFO something happened\n").unwrap();
        assert_eq!(oc.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["opencode/big-pickle", "anthropic/claude-sonnet-5"]);
        assert!(parse_opencode("").is_err());
        let pi = parse_pi("provider  model   context  max-out  thinking  images\nmock      mock-1  128K     16.4K    no        no\nanthropic claude-x 200K 64K yes yes\n").unwrap();
        assert_eq!(pi[0].id, "mock/mock-1");
        assert!(pi[0].efforts.is_empty());
        assert_eq!(pi[1].efforts, PI_EFFORTS);
        assert!(parse_pi("No models available.\n").is_err());
    }

    #[test]
    fn antigravity_uses_cli_model_ids_and_display_names() {
        let models = parse_antigravity("gemini-3.8-flash-low\tGemini 3.8 Flash (Low)\nclaude-sonnet-4-6\tClaude Sonnet 4.6 (Thinking)\n").unwrap();
        assert_eq!(models[0].id, "gemini-3.8-flash-low");
        assert_eq!(models[1].label, "Claude Sonnet 4.6 (Thinking)");
        assert_eq!(models[0].efforts, ["low", "medium", "high", "xhigh", "max"]);
        assert!(parse_antigravity("please log in").is_err());
        assert!(parse_antigravity("").is_err());
        assert!(parse_antigravity("bad id\tName").is_err());
    }

    #[test]
    fn codex_keeps_listed_models_with_their_levels() {
        let text = r#"{"models":[
            {"slug":"gpt-6-astra","display_name":"GPT-6-Astra","visibility":"list","supported_reasoning_levels":[{"effort":"low"},{"effort":"ultra"}]},
            {"slug":"gpt-reserve","display_name":"GPT-Reserve","visibility":"hide","supported_reasoning_levels":[]}]}"#;
        assert_eq!(
            parse_codex(text).unwrap(),
            vec![ModelInfo { id: "gpt-6-astra".into(), label: "GPT-6-Astra".into(), efforts: vec!["low".into(), "ultra".into()] }]
        );
        assert!(parse_codex("{}").is_err());
    }

    #[test]
    fn claude_drops_default_and_keeps_aliases_and_levels() {
        let m = parse_claude(&[
            json!({"value":"default","displayName":"Default (recommended)"}),
            json!({"value":"opus","displayName":"Opus 5.5","supportedEffortLevels":["low","max"]}),
            json!({"value":"claude-haiku-4-5-20251001","displayName":"Haiku 4.5"}),
        ]);
        assert_eq!(m.iter().map(|x| (x.id.as_str(), x.label.as_str(), x.efforts.len())).collect::<Vec<_>>(), [
            ("opus", "Opus 5.5", 2),
            ("claude-haiku-4-5-20251001", "Haiku 4.5", 0)
        ]);
    }

    #[test]
    fn kimi_models_come_from_its_config_without_levels() {
        let text = r#"default_model = "kimi-code/k3"
[models."kimi-code/k3"]
model = "k3"
capabilities = ["thinking", "image_in"]
display_name = "K3"
support_efforts = ["low", "high", "max"]
[models."kimi-code/fast"]
model = "fast"
"#;
        assert_eq!(
            parse_kimi(text).unwrap(),
            vec![
                ModelInfo { id: "kimi-code/fast".into(), label: "fast".into(), efforts: vec![] },
                ModelInfo { id: "kimi-code/k3".into(), label: "K3".into(), efforts: vec![] },
            ]
        );
        assert!(parse_kimi("").unwrap().is_empty());
    }

    #[test]
    fn codebuddy_shared_names_fall_back_to_ids() {
        let m = parse_codebuddy(&[json!({"id":"hy4free","name":"Hy4"}), json!({"id":"hy4std","name":"Hy4"}), json!({"id":"glm-5.3","name":"GLM 5.3"})]);
        assert_eq!(m.iter().map(|x| x.label.as_str()).collect::<Vec<_>>(), ["hy4free", "hy4std", "GLM 5.3"]);
        assert_eq!(m[0].efforts.len(), 6);
    }

    /// Starts the real CLIs on this machine: `cargo test models::tests::real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_machine() {
        let dir = std::env::temp_dir().join(format!("bca-model-probe-{}", std::process::id()));
        for a in collect(&dir) {
            println!("{} {} {:?} {:?}", a.kind, a.models.len(), a.models.first().map(|m| (&m.label, &m.efforts)), a.error);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handshake_line_is_found_and_errors_kept() {
        assert!(handshake_models(r#"{"type":"system","subtype":"hook_started"}"#).is_none());
        let ok = handshake_models(r#"{"type":"control_response","response":{"subtype":"success","response":{"models":[{"value":"opus"}]}}}"#);
        assert_eq!(ok.unwrap().unwrap().len(), 1);
        let err = handshake_models(r#"{"type":"control_response","response":{"subtype":"error","error":"not logged in"}}"#);
        assert!(err.unwrap().unwrap_err().contains("not logged in"));
    }

    #[test]
    fn a_listing_reads_both_outputs_and_a_stalled_one_takes_its_children_along() {
        let root = std::env::temp_dir().join(format!("bca-models-listing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut chatty = bca::platform::command("/bin/sh");
        chatty.arg("-c").arg("head -c 300000 /dev/zero >&2; echo a/b");
        assert_eq!(listing_within(chatty, &root, Duration::from_secs(10)).unwrap(), "a/b\n");

        let child = root.join("child");
        let mut stalled = bca::platform::command("/bin/sh");
        stalled.arg("-c").arg(format!("sleep 30 & echo $! > '{}'; wait", child.display()));
        let err = listing_within(stalled, &root, Duration::from_millis(500)).unwrap_err();
        assert!(err.contains("/bin/sh"), "{err}");
        let id: i32 = std::fs::read_to_string(&child).unwrap().trim().parse().unwrap();
        let gone = (0..100).any(|_| {
            let dead = unsafe { libc::kill(id, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            if !dead { std::thread::sleep(Duration::from_millis(20)); }
            dead
        });
        assert!(gone, "the listing's child outlived the timeout");
        let _ = std::fs::remove_dir_all(&root);
    }
}
