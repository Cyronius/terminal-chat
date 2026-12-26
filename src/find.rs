use crate::config::Profile;
use crate::fetch;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Group {
    Running,
    Installed,
    Agent,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub group: Group,
    pub name: String,
    pub note: String,
    pub size: u64,
    pub profile: Profile,
    // LM Studio's own model id is only known after its server starts.
    pub lm_studio_file: Option<String>,
}

#[derive(Default)]
pub struct Results {
    pub found: Vec<Found>,
    // Models that nothing on this machine can run.
    pub no_runner: usize,
}

pub struct Places {
    pub home: PathBuf,
    pub extra: Vec<PathBuf>,
    pub var: fn(&str) -> Option<String>,
    pub has: fn(&str) -> bool,
}

const SERVERS: &[(&str, &str)] = &[
    ("Ollama", "http://127.0.0.1:11434/v1"),
    ("LM Studio", "http://127.0.0.1:1234/v1"),
    ("FastFlowLM", "http://127.0.0.1:52625/v1"),
    ("Lemonade", "http://127.0.0.1:13305/v1"),
    ("llama.cpp or gufo", "http://127.0.0.1:8080/v1"),
    ("vLLM", "http://127.0.0.1:8000/v1"),
    ("Jan", "http://127.0.0.1:1337/v1"),
    ("Docker", "http://127.0.0.1:12434/engines/v1"),
];

pub struct Agent {
    pub name: &'static str,
    pub command: &'static [&'static str],
    // Where the model option goes in the command.
    model_at: usize,
    model_flag: &'static str,
    models: &'static [&'static str],
}

// Every command reads the question from stdin and must not change files.
pub const AGENTS: &[Agent] = &[
    Agent {
        name: "claude",
        command: &["claude", "-p", "--tools", "Read,Grep,Glob", "--strict-mcp-config", "--no-session-persistence"],
        model_at: 2,
        model_flag: "--model",
        models: &["haiku", "sonnet", "opus", "fable"],
    },
    Agent {
        name: "codex",
        command: &["codex", "exec", "--sandbox", "read-only", "--skip-git-repo-check", "--ephemeral", "--color", "never", "-"],
        model_at: 2,
        model_flag: "-m",
        models: &[],
    },
    Agent { name: "opencode", command: &["opencode", "run", "--agent", "plan"], model_at: 2, model_flag: "-m", models: &[] },
    Agent {
        name: "gemini",
        command: &["gemini", "--approval-mode", "plan", "-p", "Answer the question above."],
        model_at: 1,
        model_flag: "-m",
        models: &[],
    },
];

pub fn agent(name: &str, model: Option<&str>) -> Option<Profile> {
    let a = AGENTS.iter().find(|a| a.name == name)?;
    let mut command: Vec<String> = a.command.iter().map(|s| s.to_string()).collect();
    if let Some(m) = model {
        command.splice(a.model_at..a.model_at, [a.model_flag.to_string(), m.to_string()]);
    }
    Some(Profile { command, ..Default::default() })
}

// The command that opens the agent's own interface, with the session and a task.
pub fn interactive(p: &Profile, session: Option<&Path>, task: &str) -> Option<Vec<String>> {
    let a = AGENTS.iter().find(|a| a.name == p.command.first().map_or("", |s| s))?;
    let mut c = vec![a.name.to_string()];
    if let Some(i) = p.command.iter().position(|w| w == a.model_flag) {
        c.extend(p.command[i..].iter().take(2).cloned());
    }
    let mut prompt = task.to_string();
    if let Some(f) = session {
        let f = f.to_string_lossy();
        if a.name == "claude" {
            c.extend(["--append-system-prompt-file".to_string(), f.into_owned()]);
        } else {
            let then = if task.is_empty() { "Then wait for my task." } else { task };
            prompt = format!("First read {f}. It shows my recent terminal session. {then}");
        }
    }
    if !prompt.is_empty() {
        match a.name {
            "opencode" => c.push("--prompt".into()),
            "gemini" => c.push("-i".into()),
            _ => {}
        }
        c.push(prompt);
    }
    Some(c)
}

pub fn agent_models(name: &str) -> Vec<String> {
    match name {
        "codex" => {
            let home = std::env::var_os("CODEX_HOME").map_or_else(|| crate::config::home().join(".codex"), PathBuf::from);
            let v: Value = std::fs::read(home.join("models_cache.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            let list = v["models"].as_array().cloned().unwrap_or_default();
            let shown = list.iter().filter(|m| m["visibility"] == "list");
            shown.filter_map(|m| m["slug"].as_str()).map(String::from).collect()
        }
        "opencode" => {
            let Ok(p) = which::which("opencode") else { return vec![] };
            let out = std::process::Command::new(p).arg("models").output();
            let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            text.lines().map(str::trim).filter(|l| l.contains('/') && !l.contains(' ')).map(String::from).collect()
        }
        _ => AGENTS.iter().find(|a| a.name == name).map_or(&[][..], |a| a.models).iter().map(|s| s.to_string()).collect(),
    }
}

pub fn everything(p: &Places) -> Results {
    let mut r = Results::default();
    std::thread::scope(|s| {
        let probes: Vec<_> = SERVERS.iter().map(|(n, u)| s.spawn(move || running(n, u))).collect();
        let flm = s.spawn(|| if (p.has)("flm") { flm_models(&flm_list("installed"), true) } else { vec![] });
        let gufo = s.spawn(|| fetch::installed(&fetch::GUFO).map(|g| gufo_models(&gufo_list(&g))).unwrap_or_default());
        for h in probes {
            r.found.extend(h.join().unwrap_or_default());
        }
        let up = |r: &Results, n: &str| r.found.iter().any(|f| f.group == Group::Running && f.note == n);
        keep_installed_flm(&mut r.found, flm.join().unwrap_or_default());
        r.found.extend(gufo.join().unwrap_or_default());
        if !up(&r, "LM Studio") {
            lm_studio(p, &mut r);
        }
        if !up(&r, "Ollama") {
            ollama(p, &mut r);
        }
    });
    gguf_folders(p, &mut r);
    for a in AGENTS.iter().filter(|a| (p.has)(a.name)) {
        r.found.push(Found {
            group: Group::Agent,
            name: a.name.to_string(),
            note: "cloud. Sends this session to its provider".into(),
            size: 0,
            profile: agent(a.name, None).unwrap(),
            lm_studio_file: None,
        });
    }
    r.found.sort_by(|a, b| a.group.partial_cmp(&b.group).unwrap().then(a.size.cmp(&b.size)).then(a.name.cmp(&b.name)));
    r
}

// A FastFlowLM server lists its whole catalog, also the models that are not installed.
fn keep_installed_flm(found: &mut Vec<Found>, installed: Vec<Found>) {
    let served = |f: &Found| f.group == Group::Running && f.note == "FastFlowLM";
    let up = found.iter().any(served);
    if installed.is_empty() {
        return;
    }
    found.retain(|f| !served(f));
    let group = if up { Group::Running } else { Group::Installed };
    found.extend(installed.into_iter().map(|f| Found { group, ..f }));
}

// Lets a profile work again after its server stops.
fn start_command(source: &str, model: &str) -> Vec<String> {
    let c: &[&str] = match source {
        "Ollama" => &["ollama", "serve"],
        "LM Studio" => &["lms", "server", "start"],
        "FastFlowLM" => &["flm", "serve", model, "--port", "52625"],
        _ => &[],
    };
    c.iter().map(|s| s.to_string()).collect()
}

pub fn is_chat(name: &str) -> bool {
    let n = name.to_lowercase();
    let other = ["embed", "bge-", "gte-", "mmproj", "whisper", "clip", "rerank", "audio", "tts", "florence", "minilm", "-asr", "image", "minimax-h3", "yue2"];
    !other.iter().any(|w| n.contains(w))
}

pub fn models(url: &str, key: Option<&str>, wait: Duration) -> Result<Vec<String>, Box<ureq::Error>> {
    let agent = ureq::AgentBuilder::new().timeout(wait).build();
    let mut req = agent.get(&format!("{url}/models"));
    if let Some(k) = key {
        req = req.set("Authorization", &format!("Bearer {k}"));
    }
    let v: Value = req.call()?.into_json().unwrap_or_default();
    let list = v["data"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().filter_map(|m| m["id"].as_str()).map(String::from).collect())
}

fn running(source: &str, url: &str) -> Vec<Found> {
    let ids = models(url, None, Duration::from_millis(600)).unwrap_or_default();
    let ids = ids.into_iter().filter(|i| is_chat(i));
    ids.map(|id| Found {
        group: Group::Running,
        name: id.clone(),
        note: source.into(),
        size: 0,
        profile: Profile {
            url: Some(url.into()),
            start: start_command(source, &id),
            model: Some(id),
            ..Default::default()
        },
        lm_studio_file: None,
    })
    .collect()
}

fn installed(name: String, source: &str, size: u64, url: &str, start: &[&str]) -> Found {
    let gb = size as f64 / 1e9;
    let note = if size > 0 { format!("{source}, {gb:.1} GB") } else { source.to_string() };
    Found {
        group: Group::Installed,
        note,
        size,
        profile: Profile {
            url: Some(url.into()),
            model: Some(name.clone()),
            start: start.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        },
        name,
        lm_studio_file: None,
    }
}

pub fn flm_list(filter: &str) -> Value {
    let out = std::process::Command::new("flm").args(["list", "--filter", filter, "--json"]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let json = text.find('{').map_or("", |i| &text[i..]);
    serde_json::from_str(json).unwrap_or_default()
}

pub fn flm_models(v: &Value, installed_ones: bool) -> Vec<Found> {
    let list = v["models"].as_array().cloned().unwrap_or_default();
    let on_disk = list.iter().filter(|m| m["installed"].as_bool() == Some(installed_ones));
    on_disk
        .filter_map(|m| {
            let name = m["name"].as_str()?;
            let family = m["details"]["family"].as_str().unwrap_or("");
            let size = (m["footprint"].as_f64().unwrap_or(0.0) * 1e9) as u64;
            let start = ["flm", "serve", name, "--port", "52625"];
            (is_chat(name) && is_chat(family))
                .then(|| installed(name.into(), "FastFlowLM", size, "http://127.0.0.1:52625/v1", &start))
        })
        .collect()
}

fn gufo_list(program: &Path) -> Value {
    let out = std::process::Command::new(program).args(["model", "list", "--json"]).output();
    out.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default()
}

fn gufo_models(v: &Value) -> Vec<Found> {
    let list = v["models"].as_array().cloned().unwrap_or_default();
    let ids = list.iter().filter(|m| m["status"] == "installed").filter_map(|m| m["id"].as_str());
    ids.filter(|i| is_chat(i))
        .map(|id| {
            let name = id.rsplit('/').next().unwrap_or(id).trim_end_matches("-loom").to_string();
            Found { profile: gufo_profile(id), ..installed(name, "gufo", 0, "", &[]) }
        })
        .collect()
}

pub fn gufo_profile(id: &str) -> Profile {
    let port = port_for(id).to_string();
    let start = ["gufo", "serve", "--port", &port, "--no-download", "llm", "--model", id, "--served-model-name", id, "-c", "32768"];
    Profile {
        url: Some(format!("http://127.0.0.1:{port}/v1")),
        model: Some(id.into()),
        start: start.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn lm_studio(p: &Places, r: &mut Results) {
    let settings = std::fs::read_to_string(p.home.join(".lmstudio/settings.json")).unwrap_or_default();
    let settings: Value = serde_json::from_str(&settings).unwrap_or_default();
    let dir = settings["downloadsFolder"].as_str().map(PathBuf::from);
    let dir = dir.unwrap_or_else(|| p.home.join(".lmstudio/models"));
    let can_run = (p.has)("lms");
    for (file, size) in gguf_files(&dir) {
        if !can_run {
            r.found.push(gguf(&file, "LM Studio folder", size));
            continue;
        }
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let start = ["lms", "server", "start"];
        let mut f = installed(name, "LM Studio", size, "http://127.0.0.1:1234/v1", &start);
        let relative = file.strip_prefix(&dir).unwrap_or(&file).to_string_lossy().replace('\\', "/");
        f.lm_studio_file = Some(relative);
        r.found.push(f);
    }
}

fn ollama(p: &Places, r: &mut Results) {
    let dir = (p.var)("OLLAMA_MODELS").map_or_else(|| p.home.join(".ollama/models"), PathBuf::from);
    let root = dir.join("manifests");
    let mut files = Vec::new();
    walk(&root, 5, &mut files);
    for file in files {
        let rel = file.strip_prefix(&root).unwrap_or(&file).to_string_lossy().replace('\\', "/");
        let parts: Vec<&str> = rel.split('/').collect();
        let [host, owner, model, tag] = parts[..] else { continue };
        let name = match (host, owner) {
            ("registry.ollama.ai", "library") => format!("{model}:{tag}"),
            ("registry.ollama.ai", _) => format!("{owner}/{model}:{tag}"),
            _ => format!("{host}/{owner}/{model}:{tag}"),
        };
        if !is_chat(&name) {
            continue;
        }
        if !(p.has)("ollama") {
            r.no_runner += 1;
            continue;
        }
        let v: Value = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let layers = v["layers"].as_array().cloned().unwrap_or_default();
        let size = layers.iter().filter_map(|l| l["size"].as_u64()).sum();
        r.found.push(installed(name, "Ollama", size, "http://127.0.0.1:11434/v1", &["ollama", "serve"]));
    }
}

fn gguf_folders(p: &Places, r: &mut Results) {
    let var = |n: &str| (p.var)(n).map(PathBuf::from);
    let hf = var("HF_HUB_CACHE")
        .or_else(|| var("HF_HOME").map(|d| d.join("hub")))
        .unwrap_or_else(|| p.home.join(".cache/huggingface/hub"));
    let cpp = var("LLAMA_CACHE")
        .or_else(|| var("LOCALAPPDATA").map(|d| d.join("llama.cpp")))
        .unwrap_or_else(|| p.home.join(".cache/llama.cpp"));
    let mut folders = vec![(".models", p.home.join(".models")), ("Hugging Face", hf), ("llama.cpp", cpp)];
    folders.extend(p.extra.iter().map(|d| ("model_dirs", d.clone())));
    for (source, dir) in folders {
        r.found.extend(gguf_files(&dir).into_iter().map(|(file, size)| gguf(&file, source, size)));
    }
}

// The wizard downloads llama-server when it is missing.
fn gguf(file: &Path, source: &str, size: u64) -> Found {
    let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    Found { profile: gguf_profile(file), ..installed(name, source, size, "", &[]) }
}

pub fn gguf_profile(file: &Path) -> Profile {
    let path = file.to_string_lossy().into_owned();
    let port = port_for(&path).to_string();
    let start = ["llama-server", "-m", &path, "--host", "127.0.0.1", "--port", &port, "-c", "32768"];
    Profile {
        url: Some(format!("http://127.0.0.1:{port}/v1")),
        model: Some(file.file_stem().unwrap_or_default().to_string_lossy().into_owned()),
        start: start.iter().chain(sampling(&path)).map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

// The values that Liquid recommends. With the llama.cpp defaults, these models repeat themselves without end.
fn sampling(path: &str) -> &'static [&'static str] {
    let name = path.to_lowercase();
    if name.contains("lfm3") {
        &["--temp", "0.1", "--top-k", "50", "--repeat-penalty", "1.1"]
    } else if name.contains("lfm2.5") {
        &["--temp", "0.2", "--top-k", "80", "--repeat-penalty", "1.05"]
    } else {
        &[]
    }
}

// The same file always gets the same port, so a second question finds the running server.
fn port_for(path: &str) -> u16 {
    let h = path.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    18_000 + (h % 2000) as u16
}

fn gguf_files(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut files = Vec::new();
    walk(dir, 6, &mut files);
    files.retain(|f| {
        let name = f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let later_part = name.contains("-of-") && !name.contains("-00001-of-");
        name.ends_with(".gguf") && !later_part && is_chat(&name)
    });
    // metadata() follows links, because Hugging Face snapshots are links to the real files.
    files.into_iter().map(|f| (std::fs::metadata(&f).map_or(0, |m| m.len()), f)).map(|(n, f)| (f, n)).collect()
}

pub fn walk(dir: &Path, depth: u8, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if depth > 0 {
                walk(&e.path(), depth - 1, files);
            }
        } else {
            files.push(e.path());
        }
    }
}

// Finds the id that LM Studio uses for a file, such as "google/gemma-4-e4b".
pub fn match_id(ids: &[String], file: &str) -> Option<String> {
    let plain = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let (dir, name) = file.rsplit_once('/').unwrap_or(("", file));
    let (name, publisher) = (plain(name), dir.split('/').next().unwrap_or("").to_lowercase());
    let score = |id: &String| {
        let (owner, last) = id.rsplit_once('/').unwrap_or(("", id));
        let last = plain(last.split('@').next().unwrap_or(last));
        name.starts_with(&last).then(|| (last.len(), owner.to_lowercase() == publisher))
    };
    ids.iter().filter_map(|i| score(i).map(|s| (s, i))).max_by_key(|x| x.0).map(|x| x.1.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str, text: &str) {
        let f = root.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }

    fn places(home: &Path, has: fn(&str) -> bool) -> Places {
        Places { home: home.into(), extra: vec![], var: |_| None, has }
    }

    fn names(r: &Results) -> Vec<&str> {
        r.found.iter().map(|f| f.name.as_str()).collect()
    }

    // Traces: ASK-PROFILE-DETECT
    #[test]
    fn finds_gguf_files_and_skips_other_models() {
        let d = tempfile::tempdir().unwrap();
        put(d.path(), ".models/tiny-Q4_0.gguf", "12345");
        put(d.path(), ".models/big-00001-of-00002.gguf", "x");
        put(d.path(), ".models/big-00002-of-00002.gguf", "x");
        put(d.path(), ".models/mmproj-tiny.gguf", "x");
        put(d.path(), ".cache/huggingface/hub/models--o--m/snapshots/abc/m-Q8_0.gguf", "x");
        put(d.path(), ".cache/huggingface/hub/models--o--m/snapshots/abc/model.safetensors", "x");
        let mut r = Results::default();
        gguf_folders(&places(d.path(), |p| p == "llama-server"), &mut r);
        let mut n = names(&r);
        n.sort();
        assert_eq!(n, ["big-00001-of-00002", "m-Q8_0", "tiny-Q4_0"]);
        assert!(r.found[0].profile.start.contains(&"-m".to_string()));
    }

    // Traces: ASK-PROFILE-DETECT
    #[test]
    fn finds_ollama_models_from_manifests() {
        let d = tempfile::tempdir().unwrap();
        let m = r#"{"layers":[{"size":1500000000},{"size":500000000}]}"#;
        put(d.path(), ".ollama/models/manifests/registry.ollama.ai/library/qwen3/4b", m);
        put(d.path(), ".ollama/models/manifests/registry.ollama.ai/me/mine/latest", m);
        put(d.path(), ".ollama/models/manifests/registry.ollama.ai/library/nomic-embed-text/latest", m);
        let mut r = Results::default();
        ollama(&places(d.path(), |_| true), &mut r);
        let mut n = names(&r);
        n.sort();
        assert_eq!(n, ["me/mine:latest", "qwen3:4b"]);
        assert_eq!(r.found[0].size, 2_000_000_000);
    }

    // Traces: ASK-PROFILE-DETECT
    #[test]
    fn finds_lm_studio_models_in_the_folder_from_its_settings() {
        let d = tempfile::tempdir().unwrap();
        let other = d.path().join("elsewhere");
        let settings = serde_json::json!({ "downloadsFolder": other });
        put(d.path(), ".lmstudio/settings.json", &settings.to_string());
        put(d.path(), "elsewhere/LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-Q8_0.gguf", "x");
        let mut r = Results::default();
        lm_studio(&places(d.path(), |_| true), &mut r);
        assert_eq!(names(&r), ["LFM3-1.7B-Q8_0"]);
        assert_eq!(r.found[0].lm_studio_file.as_deref(), Some("LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-Q8_0.gguf"));
    }

    // Traces: ASK-PROFILE-DETECT
    #[test]
    fn a_running_flm_server_shows_only_installed_models() {
        let served = |n: &str| Found { group: Group::Running, note: "FastFlowLM".into(), ..installed(n.into(), "FastFlowLM", 0, "u", &[]) };
        let on_disk = || vec![installed("gemma3:4b".into(), "FastFlowLM", 45, "u", &["flm", "serve", "gemma3:4b"])];
        let mut found = vec![served("gemma3:4b"), served("qwen3:8b")];
        keep_installed_flm(&mut found, on_disk());
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].group, found[0].profile.start.len()), (Group::Running, 3));
        let mut found = vec![];
        keep_installed_flm(&mut found, on_disk());
        assert_eq!(found[0].group, Group::Installed);
    }

    #[test]
    fn the_model_option_goes_before_the_other_options() {
        let c = agent("codex", Some("m1")).unwrap().command;
        assert_eq!(c[..4], ["codex", "exec", "-m", "m1"]);
        assert_eq!(c.last().unwrap(), "-");
        assert!(agent("unknown", None).is_none());
    }

    // Traces: ASK-AGENT-HANDOFF
    #[test]
    fn an_agent_opens_with_the_session_and_the_task() {
        let f = Path::new("s.txt");
        let words = |n: &str, m: Option<&str>, s, t| interactive(&agent(n, m).unwrap(), s, t).unwrap().join(" ");
        assert_eq!(words("claude", Some("haiku"), Some(f), "fix it"), "claude --model haiku --append-system-prompt-file s.txt fix it");
        assert_eq!(words("claude", None, None, ""), "claude");
        assert_eq!(words("codex", Some("m"), Some(f), "fix it"), "codex -m m First read s.txt. It shows my recent terminal session. fix it");
        assert_eq!(words("opencode", None, None, "fix it"), "opencode --prompt fix it");
        assert!(interactive(&Profile { command: vec!["other".into()], ..Default::default() }, None, "").is_none());
    }

    #[test]
    fn matches_a_file_to_the_lm_studio_id() {
        let ids: Vec<String> = ["google/gemma-4-e4b", "qwen/qwen3.6-35b-a3b", "unsloth/qwen3.6-35b-a3b", "lfm3-1.7b"].map(String::from).into();
        let id = |f| match_id(&ids, f).unwrap_or_default();
        assert_eq!(id("lmstudio-community/gemma-4-E4B-it-GGUF/gemma-4-E4B-it-Q4_K_M.gguf"), "google/gemma-4-e4b");
        assert_eq!(id("unsloth/Qwen3.6-35B-A3B-GGUF/Qwen3.6-35B-A3B-UD-Q4_K_M.gguf"), "unsloth/qwen3.6-35b-a3b");
        assert_eq!(id("LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-Q8_0.gguf"), "lfm3-1.7b");
        assert_eq!(match_id(&ids, "x/other/other.gguf"), None);
    }

    // Traces: ASK-ENGINE
    #[test]
    fn gufo_shows_only_installed_chat_models() {
        let v = serde_json::json!({"models": [
            {"id": "loom-fun/bartowski-Ornith-1.5-9B-loom", "status": "installed"},
            {"id": "qwen3-tts", "status": "installed"},
            {"id": "qwen27-q4", "status": "available"},
        ]});
        let f = gufo_models(&v);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].name.as_str(), f[0].profile.start[0].as_str()), ("bartowski-Ornith-1.5-9B", "gufo"));
    }

    #[test]
    fn flm_shows_only_installed_chat_models() {
        let v = serde_json::json!({"models": [
            {"name": "gemma3:4b", "installed": true, "footprint": 4.5, "details": {"family": "gemma3"}},
            {"name": "embed-gemma:300m", "installed": true, "details": {"family": "gemma-embedding"}},
            {"name": "qwen3:8b", "installed": false, "details": {"family": "qwen3"}},
        ]});
        let f = flm_models(&v, true);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].name.as_str(), f[0].size), ("gemma3:4b", 4_500_000_000));
    }
}
