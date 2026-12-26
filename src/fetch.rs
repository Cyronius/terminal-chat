use crate::{config, find, ui};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub url: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

// One choice in the list. A large model can have more than one file.
#[derive(Clone, Debug)]
pub struct Build {
    pub name: String,
    pub files: Vec<Remote>,
}

impl Build {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

fn hub() -> String {
    std::env::var("HF_ENDPOINT").ok().filter(|s| !s.is_empty()).unwrap_or("https://huggingface.co".into())
}

fn agent() -> ureq::Agent {
    let wait = Duration::from_secs(30);
    ureq::AgentBuilder::new().timeout_connect(wait).timeout_read(wait).user_agent("a-cli").build()
}

fn json(url: &str) -> Result<Value> {
    Ok(agent().get(url).call().with_context(|| format!("cannot reach {url}"))?.into_json()?)
}

pub fn search(text: &str) -> Result<Vec<(String, u64)>> {
    let v: Value = agent()
        .get(&format!("{}/api/models", hub()))
        .query("search", text)
        .query("filter", "gguf")
        .query("sort", "downloads")
        .query("direction", "-1")
        .query("limit", "40")
        .call()
        .context("cannot search Hugging Face")?
        .into_json()?;
    let list = v.as_array().cloned().unwrap_or_default();
    let hits = list.iter().filter_map(|m| Some((m["id"].as_str()?.to_string(), m["downloads"].as_u64().unwrap_or(0))));
    Ok(hits.filter(|(id, _)| find::is_chat(id)).collect())
}

pub fn builds(repo: &str) -> Result<Vec<Build>> {
    let v = json(&format!("{}/api/models/{repo}/tree/main?recursive=true", hub()))?;
    Ok(parse_builds(&v, repo, &hub()))
}

fn parse_builds(v: &Value, repo: &str, hub: &str) -> Vec<Build> {
    let mut files: Vec<Remote> = Vec::new();
    for f in v.as_array().into_iter().flatten() {
        let (Some(path), Some(sha)) = (f["path"].as_str(), f["lfs"]["oid"].as_str()) else { continue };
        let safe = !path.split(['/', '\\']).any(|p| p == ".." || p.is_empty() || p.contains(':'));
        if path.to_lowercase().ends_with(".gguf") && find::is_chat(path) && safe {
            files.push(Remote {
                url: format!("{hub}/{repo}/resolve/main/{path}"),
                path: path.into(),
                size: f["size"].as_u64().unwrap_or(0),
                sha256: sha.into(),
            });
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut builds: Vec<Build> = Vec::new();
    for f in files {
        // "x-00002-of-00003.gguf" belongs to the same model as "x-00001-of-00003.gguf".
        let base = f.path.trim_end_matches(".gguf");
        let name = match base.rfind("-of-") {
            Some(i) if i >= 6 && base.is_char_boundary(i - 6) => &base[..i - 6],
            _ => base,
        };
        match builds.iter_mut().find(|b| b.name == name) {
            Some(b) => b.files.push(f.clone()),
            None => builds.push(Build { name: name.to_string(), files: vec![f.clone()] }),
        }
    }
    builds.sort_by_key(Build::size);
    builds
}

// Q4_K_M is the usual balance between size and quality.
pub fn usual(builds: &[Build]) -> usize {
    let has = |q: &str| builds.iter().position(|b| b.name.to_uppercase().contains(q));
    has("Q4_K_M").or_else(|| has("Q4_K")).or_else(|| has("Q4_0")).or_else(|| has("Q8_0")).unwrap_or(0)
}

// Saves into ~/.models/<owner>/<repo>/ and returns the file to load.
pub fn model(repo: &str, build: &Build) -> Result<PathBuf> {
    let dir = config::home().join(".models").join(repo);
    for f in &build.files {
        download(f, &dir.join(&f.path))?;
    }
    Ok(dir.join(&build.files[0].path))
}

pub fn download(from: &Remote, to: &Path) -> Result<()> {
    if std::fs::metadata(to).is_ok_and(|m| m.len() == from.size) {
        return Ok(());
    }
    std::fs::create_dir_all(to.parent().context("no folder")?)?;
    let part = PathBuf::from(format!("{}.part", to.display()));
    let mut hash = Sha256::new();
    let mut have = 0;
    if let Ok(mut old) = std::fs::File::open(&part) {
        ui::status("Checking the part that is already here...");
        have = std::io::copy(&mut old, &mut hash)?;
    }
    if have > from.size {
        (have, hash) = (0, Sha256::new());
    }
    if have < from.size {
        let mut req = agent().get(&from.url);
        if have > 0 {
            req = req.set("Range", &format!("bytes={have}-"));
        }
        let resp = req.call().with_context(|| format!("cannot download {}", from.url))?;
        if have > 0 && resp.status() != 206 {
            (have, hash) = (0, Sha256::new());
        }
        let mut file = std::fs::OpenOptions::new().create(true).write(true).truncate(have == 0).append(have > 0).open(&part)?;
        copy(&mut resp.into_reader(), &mut file, &mut hash, have, from)?;
        file.sync_all()?;
    }
    ui::end_status();
    let got = format!("{:x}", hash.finalize());
    if got != from.sha256 {
        std::fs::remove_file(&part)?;
        bail!("the download of {} is damaged, so it was deleted", from.path);
    }
    std::fs::rename(&part, to)?;
    Ok(())
}

fn copy(r: &mut dyn Read, file: &mut std::fs::File, hash: &mut Sha256, have: u64, from: &Remote) -> Result<()> {
    let name = from.path.rsplit('/').next().unwrap_or(&from.path);
    let (mut buf, mut done, began) = (vec![0u8; 1 << 17], have, Instant::now());
    let mut shown = Instant::now() - Duration::from_secs(1);
    loop {
        let n = r.read(&mut buf).context("the download stopped. Try again to continue it")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        done += n as u64;
        if shown.elapsed().as_millis() > 200 {
            shown = Instant::now();
            let speed = (done - have) as f64 / began.elapsed().as_secs_f64().max(0.1);
            let left = from.size.saturating_sub(done) as f64 / speed.max(1.0);
            let bar = (done * 20 / from.size.max(1)).min(20) as usize;
            ui::status(&format!(
                "{name}  \x1b[0;36m{}\x1b[0;2m{} {:.1} of {:.1} GB, {:.0} MB/s, {:.0} s left",
                "━".repeat(bar),
                "─".repeat(20 - bar),
                done as f64 / 1e9,
                from.size as f64 / 1e9,
                speed / 1e6,
                left
            ));
        }
    }
    if done != from.size {
        bail!("the download stopped early. Try again to continue it");
    }
    Ok(())
}

fn data_dir() -> PathBuf {
    let var = |n: &str| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("A_DATA_DIR")
        .or_else(|| if cfg!(windows) { var("LOCALAPPDATA").map(|d| d.join("a")) } else { None })
        .or_else(|| var("XDG_DATA_HOME").map(|d| d.join("a")))
        .unwrap_or_else(|| config::home().join(".local/share/a"))
}

// A program from GitHub that runs models.
pub struct Engine {
    pub name: &'static str,
    pub program: &'static str,
    release: fn() -> Result<Value>,
    // The file name between the version and the end, for this machine.
    build: fn() -> Option<&'static str>,
    prefix: &'static str,
}

pub const LLAMA: Engine = Engine {
    name: "llama.cpp",
    program: "llama-server",
    release: || {
        let latest = "https://github.com/ggml-org/llama.cpp/releases/latest/download/nightly-tag.txt";
        let tag = agent().get(latest).call().context("cannot reach GitHub")?.into_string()?.trim().to_string();
        if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
            bail!("GitHub gave an unknown llama.cpp version");
        }
        json(&format!("https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/{tag}"))
    },
    build: || match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("bin-win-vulkan-x64.zip"),
        ("windows", "aarch64") => Some("bin-win-vulkan-arm64.zip"),
        ("linux", "x86_64") => Some("bin-ubuntu-vulkan-x64.tar.gz"),
        ("linux", "aarch64") => Some("bin-ubuntu-vulkan-arm64.tar.gz"),
        ("macos", "aarch64") => Some("bin-macos-arm64.tar.gz"),
        _ => None,
    },
    prefix: "llama",
};

pub const GUFO: Engine = Engine {
    name: "gufo",
    program: "gufo",
    release: || json("https://api.github.com/repos/gufo-org/gufo/releases/latest"),
    build: || match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("windows-x86_64.zip"),
        ("linux", "x86_64") => Some("linux-x86_64.tar.gz"),
        _ => None,
    },
    prefix: "gufo",
};

// gufo has code only for the GPUs of Strix Halo, Strix Point and their successors.
pub fn gufo_runs_on(cpu: &str) -> bool {
    let c = cpu.to_uppercase();
    c.contains("RYZEN AI MAX") || c.contains("RYZEN AI 9 ")
}

pub fn cpu() -> String {
    let text = if cfg!(windows) {
        let key = r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0";
        let out = std::process::Command::new("reg.exe").args(["query", key, "-v", "ProcessorNameString"]).output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    } else {
        std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default()
    };
    text.lines().find(|l| l.contains("ProcessorNameString") || l.starts_with("model name")).unwrap_or_default().to_string()
}

pub fn installed(e: &Engine) -> Option<PathBuf> {
    if let Ok(p) = which::which(e.program) {
        return Some(p);
    }
    let mut files = Vec::new();
    find::walk(&data_dir().join(e.name), 4, &mut files);
    let file = format!("{}{}", e.program, std::env::consts::EXE_SUFFIX);
    files.into_iter().find(|f| f.file_name().is_some_and(|n| n == file.as_str()))
}

pub fn install(e: &Engine) -> Result<PathBuf> {
    if let Some(p) = installed(e) {
        return Ok(p);
    }
    let build = (e.build)().with_context(|| format!("{} has no ready build for this machine. Install {} yourself", e.name, e.program))?;
    let v = (e.release)()?;
    let tag = v["tag_name"].as_str().filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')).context("GitHub gave an unknown version")?;
    let name = format!("{}-{tag}-{build}", e.prefix);
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let asset = assets.iter().find(|a| a["name"] == name.as_str()).with_context(|| format!("{name} does not exist"))?;
    let sha = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).context("the build has no checksum")?;
    let from = Remote {
        url: asset["browser_download_url"].as_str().unwrap_or_default().into(),
        path: name.clone(),
        size: asset["size"].as_u64().unwrap_or(0),
        sha256: sha.into(),
    };
    ui::say(&format!("Getting {} {tag} from GitHub, {} MB. It runs the model.", e.name, from.size / 1_000_000));
    let root = data_dir().join(e.name);
    let archive = root.join(&name);
    download(&from, &archive)?;
    let temp = root.join(format!("{tag}.part"));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp)?;
    // The tar in Git Bash cannot read zip files, but the one in Windows can.
    let tar = if cfg!(windows) { r"C:\Windows\System32\tar.exe" } else { "tar" };
    let done = std::process::Command::new(tar).arg("-xf").arg(&archive).arg("-C").arg(&temp).status()?;
    if !done.success() {
        bail!("cannot unpack {}", archive.display());
    }
    std::fs::rename(&temp, root.join(tag))?;
    std::fs::remove_file(&archive)?;
    installed(e).with_context(|| format!("the build of {} has no {}", e.name, e.program))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_split_files_and_selects_the_usual_build() {
        let f = |p: &str, size: u64| serde_json::json!({"path": p, "size": size, "lfs": {"oid": "aa"}});
        let v = serde_json::json!([
            f("m-Q8_0.gguf", 80), f("m-Q4_K_M.gguf", 40), f("mmproj-m.gguf", 1), f("../evil.gguf", 1),
            f("big/m-F16-00001-of-00002.gguf", 100), f("big/m-F16-00002-of-00002.gguf", 60),
            {"path": "README.md", "size": 5},
        ]);
        let b = parse_builds(&v, "o/m", "https://h");
        let got: Vec<_> = b.iter().map(|b| (b.name.as_str(), b.files.len(), b.size())).collect();
        assert_eq!(got, [("m-Q4_K_M", 1, 40), ("m-Q8_0", 1, 80), ("big/m-F16", 2, 160)]);
        assert_eq!(usual(&b), 0);
        assert_eq!(b[2].files[0].url, "https://h/o/m/resolve/main/big/m-F16-00001-of-00002.gguf");
    }

    // Traces: ASK-ENGINE
    #[test]
    fn gufo_is_offered_only_for_its_processors() {
        for (cpu, runs) in [
            ("AMD Ryzen AI 9 HX PRO 370 w/ Radeon 890M", true),
            ("AMD RYZEN AI MAX+ 395 w/ Radeon 8060S", true),
            ("AMD Ryzen AI 7 350 w/ Radeon 860M", false),
            ("AMD Ryzen 9 7950X 16-Core Processor", false),
            ("Intel(R) Core(TM) Ultra 9 285K", false),
            ("", false),
        ] {
            assert_eq!(gufo_runs_on(cpu), runs, "{cpu}");
        }
    }
}
