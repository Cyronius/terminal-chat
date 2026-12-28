use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub model_dirs: Vec<PathBuf>,
    // Commands that the agent may never run, such as "git push".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
    // Commands that never ask, in every project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    // `false` makes commands that only read ask too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    // The same as `allow`, for one project folder.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: crate::mcp::Servers,
    // The answer to "start with each window". Without an answer, the wizard asks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup: Option<bool>,
    pub profiles: BTreeMap<String, Profile>,
}

// Either a server (`url` and `model`) or an agent (`command`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    // A key, or `$NAME` for an environment variable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    // Starts the server when it is not running.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub start: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
}

impl Profile {
    pub fn is_cloud(&self) -> bool {
        match &self.url {
            Some(u) => !is_local(u),
            None => true,
        }
    }
}

pub fn is_local(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let host_port = rest.split('/').next().unwrap_or("");
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host_port.split(':').next().unwrap_or(""),
    };
    if host == "localhost" || host.ends_with(".local") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => false,
    }
}

pub fn path() -> PathBuf {
    let var = |n: &str| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("A_CONFIG_DIR")
        .or_else(|| if cfg!(windows) { var("APPDATA").map(|d| d.join("a")) } else { None })
        .or_else(|| var("XDG_CONFIG_HOME").map(|d| d.join("a")))
        .unwrap_or_else(|| home().join(".config").join("a"))
        .join("config.toml")
}

pub fn home() -> PathBuf {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).map(PathBuf::from).unwrap_or_default()
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("cannot read {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("no config folder")?;
        std::fs::create_dir_all(dir)?;
        // Write a copy first, so a crash cannot leave half a file.
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, toml::to_string(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    // Adds the profile under a free name, or finds the same profile again.
    pub fn add(&mut self, name: &str, profile: Profile) -> String {
        let base = slug(name);
        let mut n = 1;
        loop {
            let name = if n == 1 { base.clone() } else { format!("{base}-{n}") };
            match self.profiles.get(&name) {
                Some(p) if *p != profile => n += 1,
                _ => {
                    self.profiles.insert(name.clone(), profile);
                    return name;
                }
            }
        }
    }
}

// "LiquidAI/LFM3-1.7B-Q8_0.gguf" becomes "lfm3-1.7b", which is easy to type after @.
pub fn slug(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name).to_lowercase();
    let last = last.trim_end_matches(".gguf");
    let mut parts: Vec<&str> = last.split(['-', '_', ':', ' ', '@']).filter(|p| !p.is_empty()).collect();
    let quant = |p: &str| {
        let q = p.strip_prefix("iq").or_else(|| p.strip_prefix('q')).or_else(|| p.strip_prefix("bf")).or_else(|| p.strip_prefix('f'));
        q.is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
    };
    if let Some(i) = parts.iter().position(|p| quant(p)).filter(|i| *i > 0) {
        parts.truncate(i);
    }
    parts.retain(|p| !matches!(*p, "gguf" | "it" | "instruct" | "ud"));
    if parts.is_empty() { "model".into() } else { parts.join("-") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_short() {
        assert_eq!(slug("LiquidAI/LFM3-1.7B-GGUF/LFM3-1.7B-Q8_0.gguf"), "lfm3-1.7b");
        assert_eq!(slug("gemma-4-E4B-it-Q4_K_M.gguf"), "gemma-4-e4b");
        assert_eq!(slug("Qwen3.6-35B-A3B-UD-Q4_K_M.gguf"), "qwen3.6-35b-a3b");
        assert_eq!(slug("gemma3:4b"), "gemma3-4b");
        assert_eq!(slug("claude"), "claude");
        assert_eq!(slug("gguf"), "model");
    }

    // Traces: ASK-CLOUD-NOTICE
    #[test]
    fn local_addresses_are_not_cloud() {
        for u in ["http://127.0.0.1:1234/v1", "http://localhost/v1", "http://192.168.1.9:8080", "http://[::1]:80/v1", "http://box.local/v1"] {
            assert!(is_local(u), "{u}");
        }
        for u in ["https://api.openai.com/v1", "http://localhost.evil.com/v1", "http://8.8.8.8/v1"] {
            assert!(!is_local(u), "{u}");
        }
        assert!(Profile { command: vec!["codex".into()], ..Default::default() }.is_cloud());
    }

    #[test]
    fn same_name_different_model_gets_a_number() {
        let p = |u: &str| Profile { url: Some(u.into()), ..Default::default() };
        let mut c = Config::default();
        assert_eq!(c.add("m", p("a")), "m");
        assert_eq!(c.add("m", p("b")), "m-2");
        assert_eq!(c.add("m", p("a")), "m");
    }

    #[test]
    fn config_survives_a_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x").join("config.toml");
        let mut c = Config::load(&f).unwrap();
        assert!(c.last.is_none());
        c.last = Some(c.add("codex", Profile { command: vec!["codex".into(), "exec".into()], ..Default::default() }));
        c.model_dirs.push("D:/models".into());
        c.save(&f).unwrap();
        let again = Config::load(&f).unwrap();
        assert_eq!(again.last.as_deref(), Some("codex"));
        assert_eq!(again.profiles, c.profiles);
        assert_eq!(again.model_dirs, c.model_dirs);
    }
}
