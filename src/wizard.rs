use crate::config::{home, Config, Profile};
use crate::find::{self, Found, Group, Places};
use crate::ui::{self, row, Row};
use crate::{ask, fetch};
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::time::Duration;

const DOWNLOADS: &[(&str, &str, f64, &str)] = &[
    ("LiquidAI/LFM3-1.7B-GGUF", "LFM3-1.7B-Q4_K_M", 1.1, "smallest and fastest. Liquid license"),
    ("unsloth/Qwen3.5-4B-GGUF", "Qwen3.5-4B-Q4_K_M", 2.7, "small. Apache 2.0 license"),
    ("LiquidAI/LFM2.5-8B-A1B-GGUF", "LFM2.5-8B-A1B-Q4_K_M", 5.2, "larger but still fast. Liquid license"),
    ("lmstudio-community/gemma-4-E4B-it-GGUF", "gemma-4-E4B-it-Q4_K_M", 5.3, "Apache 2.0 license"),
    ("unsloth/Qwen3.5-9B-GGUF", "Qwen3.5-9B-Q4_K_M", 5.7, "slowest here. Apache 2.0 license"),
];

// Returns the profile to use, or None when the user cancels. Saves only on success.
pub fn run(cfg: &mut Config, file: &Path, question_waits: bool) -> Result<Option<String>> {
    ui::status("Looking for models and agents...");
    let places = Places {
        home: home(),
        extra: cfg.model_dirs.clone(),
        var: |n| std::env::var(n).ok().filter(|v| !v.is_empty()),
        has: |p| which::which(p).is_ok(),
    };
    let results = find::everything(&places);
    ui::end_status();
    let (agents, local): (Vec<Found>, Vec<Found>) = results.found.into_iter().partition(|f| f.group == Group::Agent);

    let title = if question_waits { "Set up a model. Your question waits." } else { "Set up a model" };
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    let agent_note = match names.is_empty() {
        true => "none found on this machine".to_string(),
        false => format!("for slow machines. Sends this session to a provider. {}", names.join(", ")),
    };
    let mut local_note = format!("{} found. Private", local.len());
    if results.no_runner > 0 {
        local_note += &format!(". {} more need Ollama to run", results.no_runner);
    }
    let rows = [
        row("", "Use a local model that you have", local_note),
        row("", "Download a local model for the built-in \x1b[1;36mA\x1b[0mgent", "from Hugging Face. Private"),
        row("", "Connect to a model server", "any OpenAI-compatible address"),
        row("", "Use other agents", agent_note),
    ];
    let mut marks = vec![!local.is_empty(), local.is_empty(), false, false];
    'start: loop {
        let Some(steps) = ui::check(title, &rows, marks.clone())? else { return Ok(None) };
        marks = (0..rows.len()).map(|i| steps.contains(&i)).collect();
        let mut draft = Config { profiles: cfg.profiles.clone(), ..Default::default() };
        let mut first = None;
        for step in steps {
            let done = match step {
                0 => use_local(&mut draft, &local),
                1 => use_download(&mut draft),
                2 => use_server(&mut draft),
                _ => use_agents(&mut draft, &agents),
            };
            match done {
                Ok(Some(name)) => first = first.or(Some(name)),
                Ok(None) => continue 'start,
                Err(e) => {
                    ui::end_status();
                    ui::say(&format!("\x1b[31m{e:#}\x1b[0m"));
                    continue 'start;
                }
            }
        }
        cfg.profiles = draft.profiles;
        cfg.last = first.clone();
        cfg.save(file)?;
        return Ok(first);
    }
}

fn use_local(cfg: &mut Config, local: &[Found]) -> Result<Option<String>> {
    if local.is_empty() {
        bail!("No local model found. You can download one.");
    }
    let rows: Vec<Row> = local
        .iter()
        .map(|f| row(if f.group == Group::Running { "Ready now" } else { "On this machine" }, &f.name, &f.note))
        .collect();
    let Some(i) = ui::choose("Choose a local model", &rows, 0)? else { return Ok(None) };
    let f = &local[i];
    let mut profile = f.profile.clone();
    if let Some(file) = &f.lm_studio_file {
        ask::ready("LM Studio", &profile)?;
        let ids = find::models(profile.url.as_deref().unwrap_or_default(), None, Duration::from_secs(10))
            .map_err(|e| anyhow::anyhow!("LM Studio does not answer: {e}"))?;
        profile.model = Some(find::match_id(&ids, file).context("LM Studio does not list this model")?);
    } else if profile.start.first().is_some_and(|s| s == "llama-server") {
        fetch::install_llama()?;
    }
    Ok(Some(cfg.add(&f.name, profile)))
}

fn use_download(cfg: &mut Config) -> Result<Option<String>> {
    loop {
        let mut rows: Vec<Row> =
            DOWNLOADS.iter().map(|d| row("Suggested", d.1, format!("{:.1} GB, {}", d.2, d.3))).collect();
        rows.push(row("More", "Search Hugging Face...", ""));
        let Some(i) = ui::choose("Download a local model", &rows, 0)? else { return Ok(None) };
        let picked = match DOWNLOADS.get(i) {
            Some((repo, name, ..)) => {
                let all = fetch::builds(repo)?;
                let b = all.into_iter().find(|b| b.name == *name).context("this file is no longer available")?;
                Some((repo.to_string(), b))
            }
            None => search()?,
        };
        let Some((repo, build)) = picked else { continue };
        ui::say(&format!("Saving to ~/.models. Ctrl+C stops, and the next try continues. ({:.1} GB)", build.size() as f64 / 1e9));
        fetch::install_llama()?;
        let file = fetch::model(&repo, &build)?;
        let profile = find::gguf_profile(&file);
        return Ok(Some(cfg.add(&build.name, profile)));
    }
}

fn search() -> Result<Option<(String, fetch::Build)>> {
    let Some(text) = ui::line("Search Hugging Face:", false)? else { return Ok(None) };
    let hits = fetch::search(&text)?;
    if hits.is_empty() {
        ui::say(&format!("Nothing found for \"{text}\"."));
        return Ok(None);
    }
    let rows: Vec<Row> = hits.iter().map(|h| row("", &h.0, format!("{} downloads", h.1))).collect();
    let Some(i) = ui::choose(&format!("Results for \"{text}\""), &rows, 0)? else { return Ok(None) };
    let repo = hits[i].0.clone();
    let builds = fetch::builds(&repo)?;
    if builds.is_empty() {
        ui::say("That page has no file that we can use.");
        return Ok(None);
    }
    let start = fetch::usual(&builds);
    let rows: Vec<Row> = builds
        .iter()
        .enumerate()
        .map(|(n, b)| {
            let note = if n == start { ", the usual choice" } else { "" };
            row("", &b.name, format!("{:.1} GB{note}", b.size() as f64 / 1e9))
        })
        .collect();
    Ok(ui::choose("Choose a size", &rows, start)?.map(|i| (repo, builds[i].clone())))
}

fn use_server(cfg: &mut Config) -> Result<Option<String>> {
    let Some(text) = ui::line("Server address:", false)? else { return Ok(None) };
    let url = server_url(&text);
    let mut key: Option<String> = None;
    let ids = loop {
        ui::status(&format!("Asking {url} for its models..."));
        let answer = find::models(&url, ask::real_key(key.as_deref())?.as_deref(), Duration::from_secs(15));
        ui::end_status();
        match answer.map_err(|e| *e) {
            Ok(ids) => break ids,
            Err(ureq::Error::Status(401 | 403, _)) => {
                if key.is_some() {
                    ui::say("The server did not accept that key.");
                }
                key = ui::line("API key, or $NAME of an environment variable:", true)?;
                if key.is_none() {
                    return Ok(None);
                }
            }
            Err(e) => bail!("{url} does not answer: {e}"),
        }
    };
    let chat: Vec<String> = ids.iter().filter(|i| find::is_chat(i)).cloned().collect();
    let ids = if chat.is_empty() { ids } else { chat };
    let model = match ids.len() {
        0 => ui::line("The server lists no models. Model name:", false)?,
        1 => Some(ids[0].clone()),
        _ => {
            let rows: Vec<Row> = ids.iter().map(|i| row("", i, "")).collect();
            ui::choose("Choose a model", &rows, 0)?.map(|i| ids[i].clone())
        }
    };
    let Some(model) = model else { return Ok(None) };
    if key.as_deref().is_some_and(|k| !k.starts_with('$')) {
        ui::say(&format!("The key is saved as plain text in {}.", crate::config::path().display()));
    }
    let profile = Profile { url: Some(url), model: Some(model.clone()), key, ..Default::default() };
    Ok(Some(cfg.add(&model, profile)))
}

pub fn server_url(text: &str) -> String {
    let t = text.trim().trim_end_matches('/').trim_end_matches("/chat/completions").trim_end_matches("/models");
    let full = match t.contains("://") {
        true => t.to_string(),
        false if crate::config::is_local(t) => format!("http://{t}"),
        false => format!("https://{t}"),
    };
    let has_path = full.split_once("://").is_some_and(|x| x.1.contains('/'));
    if has_path { full } else { format!("{full}/v1") }
}

fn use_agents(cfg: &mut Config, agents: &[Found]) -> Result<Option<String>> {
    if agents.is_empty() {
        let known: Vec<&str> = find::AGENTS.iter().map(|a| a.name).collect();
        bail!("No agent found. These are supported: {}.", known.join(", "));
    }
    let rows: Vec<Row> = agents.iter().map(|a| row("", &a.name, &a.note)).collect();
    let marks = vec![agents.len() == 1; agents.len()];
    let Some(picked) = ui::check("Choose agents", &rows, marks)? else { return Ok(None) };
    let mut first = None;
    for i in picked {
        let name = &agents[i].name;
        ui::status(&format!("Asking {name} for its models..."));
        let models = find::agent_models(name);
        ui::end_status();
        let mut rows = vec![row("", "Its own default", "")];
        rows.extend(models.iter().map(|m| row("", m, "")));
        rows.push(row("", "Another model...", "type the name"));
        let title = format!("Model for {name}");
        let Some(m) = ui::choose(&title, &rows, 0)? else { return Ok(None) };
        let model = match m {
            0 => None,
            m if m <= models.len() => Some(models[m - 1].clone()),
            _ => match ui::line("Model name:", false)? {
                Some(t) => Some(t),
                None => return Ok(None),
            },
        };
        let profile = find::agent(name, model.as_deref()).context("unknown agent")?;
        cfg.profiles.insert(name.clone(), profile);
        first = first.or(Some(name.clone()));
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_addresses_become_full() {
        assert_eq!(server_url("localhost:8000"), "http://localhost:8000/v1");
        assert_eq!(server_url("192.168.1.5:1234/"), "http://192.168.1.5:1234/v1");
        assert_eq!(server_url("api.openai.com"), "https://api.openai.com/v1");
        assert_eq!(server_url("https://openrouter.ai/api/v1/"), "https://openrouter.ai/api/v1");
        assert_eq!(server_url("http://h:1/v1/chat/completions"), "http://h:1/v1");
    }
}
