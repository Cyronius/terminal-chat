use crate::config::{home, Config, Profile};
use crate::find::{self, Found, Group, Places};
use crate::ui::{self, row, Row};
use crate::{ask, fetch, mcp};
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::time::Duration;

const DOWNLOADS: &[(&str, &str, f64, &str)] = &[
    ("ornith-ai/Ornith-1.5-9B-GGUF", "Ornith-1.5-9B-Q4_K_M", 5.8, "the best here, but the slowest here. MIT license"),
    ("LiquidAI/LFM3-1.7B-GGUF", "LFM3-1.7B-Q4_K_M", 1.1, "good agent, weak answers. Liquid license"),
    ("unsloth/Qwen3.5-4B-GGUF", "Qwen3.5-4B-Q4_K_M", 2.7, "small, but a weak agent. Apache 2.0 license"),
    ("LiquidAI/LFM2.5-8B-A1B-GGUF", "LFM2.5-8B-A1B-Q4_K_M", 5.2, "good answers, weak agent. Liquid license"),
    ("lmstudio-community/gemma-4-E4B-it-GGUF", "gemma-4-E4B-it-Q4_K_M", 5.3, "weak agent. Apache 2.0 license"),
];

// For gufo, which needs its own package of each model.
const GUFO_DOWNLOADS: &[(&str, &str, f64, &str)] = &[
    ("loom-fun/bartowski-Ornith-1.5-9B-loom", "Ornith-1.5-9B", 7.6, "the best here. MIT license"),
    ("loom-fun/bartowski-LFM3-1.7B-loom", "LFM3-1.7B", 1.1, "good agent, weak answers. Liquid license"),
    ("loom-fun/unsloth-Qwen3.5-4B-loom", "Qwen3.5-4B", 4.1, "small, but a weak agent. Apache 2.0 license"),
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
    let servers = mcp::known(&home());
    let mcp_note = match servers.len() {
        0 => "add one with `a --add-mcp`".to_string(),
        n => format!("{n} found. All are off until you select them"),
    };
    let rows = [
        row("", "Use a local model that you have", local_note),
        row("", "Download a local model for the built-in \x1b[1;36mA\x1b[0mgent", "from Hugging Face. Private"),
        row("", "Connect to a model server", "any OpenAI-compatible address"),
        row("", "Use other agents", agent_note),
        row("", "Select MCP tools for the built-in agent", mcp_note),
    ];
    let mut marks = vec![!local.is_empty(), local.is_empty(), false, false, false];
    'start: loop {
        let Some(steps) = ui::check(title, &rows, marks.clone())? else { return Ok(None) };
        marks = (0..rows.len()).map(|i| steps.contains(&i)).collect();
        let mut draft = Config { profiles: cfg.profiles.clone(), mcp: cfg.mcp.clone(), ..Default::default() };
        let mut first = None;
        for step in steps {
            let done = match step {
                0 => use_local(&mut draft, &local),
                1 => use_download(&mut draft),
                2 => use_server(&mut draft),
                3 => use_agents(&mut draft, &agents),
                _ => match use_mcp(&mut draft, &servers) {
                    Ok(true) => continue,
                    Ok(false) => Ok(None),
                    Err(e) => Err(e),
                },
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
        (cfg.profiles, cfg.mcp) = (draft.profiles, draft.mcp);
        let first = first.or(cfg.last.clone()).filter(|n| cfg.profiles.contains_key(n));
        cfg.last = first.clone();
        cfg.save(file)?;
        if first.is_none() {
            ui::say("The tools are saved. Now set up a model.");
            marks = vec![!local.is_empty(), local.is_empty(), false, false, false];
            continue;
        }
        return Ok(first);
    }
}

// Saves which servers are on. False means back.
fn use_mcp(cfg: &mut Config, known: &[(String, mcp::Server)]) -> Result<bool> {
    let mut all: Vec<(String, mcp::Server)> = cfg.mcp.iter().filter(|(_, s)| s.from.is_none()).map(|(n, s)| (n.clone(), s.clone())).collect();
    let own = |all: &[(String, mcp::Server)], n: &str| all.iter().any(|(a, _)| a == n);
    let more: Vec<_> = known.iter().filter(|(n, _)| !own(&all, n)).cloned().collect();
    all.extend(more);
    if all.is_empty() {
        bail!("No MCP server found. Add one with `a --add-mcp <name> <command or address>`.");
    }
    let mut rows: Vec<Row> = all
        .iter()
        .map(|(n, s)| {
            // Only the program or the host, because the rest can have a key in it.
            let what = s.url.as_deref().map_or(s.command.first().cloned().unwrap_or_default(), |u| u.split('/').take(3).collect::<Vec<_>>().join("/"));
            row("", n, format!("{what}   {}", s.from.as_ref().map_or("added by you".into(), |f| format!("from {f}"))))
        })
        .collect();
    rows.push(row("", "None", "turn all of them off"));
    let marks = all.iter().map(|(n, _)| cfg.mcp.get(n).is_some_and(|s| !s.off)).chain([false]).collect();
    let Some(picked) = ui::check("Which MCP servers can the agent use?", &rows, marks)? else { return Ok(false) };
    let none = picked.contains(&all.len());
    for (i, (name, s)) in all.into_iter().enumerate() {
        let off = none || !picked.contains(&i);
        match cfg.mcp.get_mut(&name) {
            Some(old) => old.off = off,
            None if !off => drop(cfg.mcp.insert(name, mcp::Server { from: s.from, ..Default::default() })),
            None => {}
        }
    }
    Ok(true)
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
        fetch::install(&fetch::LLAMA)?;
    }
    Ok(Some(cfg.add(&f.name, profile)))
}

fn use_download(cfg: &mut Config) -> Result<Option<String>> {
    let mut engines: Vec<(&str, &str)> = vec![("llama.cpp", "has the most models")];
    if fetch::gufo_runs_on(&fetch::cpu()) {
        engines.insert(0, ("gufo", "the fastest for the GPU of this computer"));
    }
    if which::which("flm").is_ok() {
        engines.push(("FastFlowLM", "uses the NPU, so the GPU stays free"));
    }
    loop {
        let rows: Vec<Row> = engines.iter().map(|e| row("", e.0, e.1)).collect();
        // One possible engine is not a question.
        let i = if rows.len() == 1 { Some(0) } else { ui::choose("Which engine runs the model?", &rows, 0)? };
        let Some(i) = i else { return Ok(None) };
        let done = match engines[i].0 {
            "gufo" => gufo_download(cfg)?,
            "FastFlowLM" => flm_download(cfg)?,
            _ => llama_download(cfg)?,
        };
        if done.is_some() || rows.len() == 1 {
            return Ok(done);
        }
    }
}

// Runs a program that shows its own progress.
fn show_run(program: &Path, args: &[&str]) -> Result<()> {
    ui::show_cursor();
    let done = std::process::Command::new(program).args(args).status()?;
    if !done.success() {
        bail!("{} {} failed with {done}", program.display(), args.join(" "));
    }
    Ok(())
}

fn gufo_download(cfg: &mut Config) -> Result<Option<String>> {
    let rows: Vec<Row> = GUFO_DOWNLOADS.iter().map(|d| row("Suggested", d.1, format!("{:.1} GB, {}", d.2, d.3))).collect();
    let Some(i) = ui::choose("Download a model for gufo", &rows, 0)? else { return Ok(None) };
    let (id, name, ..) = GUFO_DOWNLOADS[i];
    show_run(&fetch::install(&fetch::GUFO)?, &["model", "install", id])?;
    Ok(Some(cfg.add(name, find::gufo_profile(id))))
}

fn flm_download(cfg: &mut Config) -> Result<Option<String>> {
    let mut found = find::flm_models(&find::flm_list("not-installed"), false);
    // Above about 10 GB, a model is too slow for this.
    found.retain(|f| f.size < 10_000_000_000);
    found.sort_by_key(|f| f.size);
    if found.is_empty() {
        bail!("FastFlowLM lists no more models");
    }
    let rows: Vec<Row> = found.iter().map(|f| row("", &f.name, &f.note)).collect();
    let Some(i) = ui::choose("Download a model for FastFlowLM", &rows, 0)? else { return Ok(None) };
    show_run(&which::which("flm")?, &["pull", &found[i].name])?;
    Ok(Some(cfg.add(&found[i].name, found[i].profile.clone())))
}

fn llama_download(cfg: &mut Config) -> Result<Option<String>> {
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
        fetch::install(&fetch::LLAMA)?;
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
