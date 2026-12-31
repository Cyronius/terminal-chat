use serde::{Deserialize, Serialize};
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const NEW: &str = "2026-07-28";
const OLD: &str = "2025-11-25";
const START_LIMIT: Duration = Duration::from_secs(60);
const CALL_LIMIT: Duration = Duration::from_secs(300);
// Small models fail when they see too many tools.
const MAX_TOOLS: usize = 24;
const MAX_ABOUT: usize = 400;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    // "claude", "codex" or "opencode": use the settings from there, so no secret is copied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    // Only these tools. Empty means all.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    // Values can be `$NAME` for an environment variable.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

pub type Servers = BTreeMap<String, Server>;

// The servers in the user's own settings of other agents. A project's file does not count, because a repo could bring it.
pub fn known(home: &Path) -> Vec<(String, Server)> {
    let read = |f: &str| std::fs::read_to_string(home.join(f)).ok();
    let as_json = |f: &str| read(f).and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let codex = read(".codex/config.toml").and_then(|t| toml::from_str::<Value>(&t).ok());
    let sources = [
        ("claude", as_json(".claude.json").map(|v| v["mcpServers"].clone())),
        ("codex", codex.map(|v| v["mcp_servers"].clone())),
        ("opencode", as_json(".config/opencode/opencode.json").map(|v| v["mcp"].clone())),
    ];
    let mut all: Vec<(String, Server)> = Vec::new();
    for (from, list) in sources {
        for (name, v) in list.as_ref().and_then(Value::as_object).into_iter().flatten() {
            let s = from_settings(v);
            if (s.url.is_some() || !s.command.is_empty()) && !all.iter().any(|(n, _)| n == name) {
                all.push((name.clone(), Server { from: Some(from.into()), ..s }));
            }
        }
    }
    all
}

fn from_settings(v: &Value) -> Server {
    let words = |v: &Value| -> Vec<String> {
        match v {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            _ => vec![],
        }
    };
    let map = |names: &[&str]| -> BTreeMap<String, String> {
        let all = names.iter().filter_map(|n| v[*n].as_object()).flatten();
        all.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()
    };
    let mut headers = map(&["headers", "http_headers"]);
    if let Some(name) = v["bearer_token_env_var"].as_str() {
        headers.insert("Authorization".into(), format!("Bearer ${{{name}}}"));
    }
    let mut command = words(&v["command"]);
    command.extend(words(&v["args"]));
    Server { command, url: v["url"].as_str().map(String::from), env: map(&["env", "environment"]), headers, ..Default::default() }
}

// "$NAME" and "${NAME}" become the value of the environment variable.
fn filled(text: &str) -> Result<String> {
    let get = |n: &str| std::env::var(n).with_context(|| format!("the environment variable {n} is not set"));
    if let Some(name) = text.strip_prefix('$').filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
        return get(name);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let (name, end) = after.split_once('}').context("a } is missing")?;
        let (name, usual) = name.split_once(":-").map_or((name, None), |(n, u)| (n, Some(u)));
        out += before;
        out += &get(name).or_else(|e| usual.map(String::from).ok_or(e))?;
        rest = end;
    }
    Ok(out + rest)
}

pub struct Tool {
    // The name that the model sees, such as "github__search".
    pub full: String,
    pub server: String,
    name: String,
    about: String,
    schema: Value,
    at: usize,
}

impl Tool {
    // The text of a saved permission.
    pub fn rule(&self) -> String {
        format!("{RULE}{}/{}", self.server, self.name)
    }
}

pub const RULE: &str = "MCP tool: ";

#[derive(Default)]
pub struct Mcp {
    links: Vec<Link>,
    pub tools: Vec<Tool>,
}

impl Mcp {
    // Starts all servers together. One that fails gives a message and does not stop the others.
    pub fn start(servers: &Servers, home: &Path, folder: &Path) -> (Mcp, Vec<String>) {
        let known = if servers.values().any(|s| s.from.is_some()) { known(home) } else { vec![] };
        let started: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = servers
                .iter()
                .filter(|(_, s)| !s.off)
                .map(|(name, s)| {
                    let real = match &s.from {
                        Some(from) => known.iter().find(|(n, k)| n == name && k.from.as_ref() == Some(from)).map(|(_, k)| k),
                        None => Some(s),
                    };
                    let real = real.map(|r| Server { tools: s.tools.clone(), ..r.clone() });
                    (name, scope.spawn(move || Link::open(&real.context("its settings are gone")?, folder)))
                })
                .collect();
            threads.into_iter().map(|(n, t)| (n, t.join().unwrap_or_else(|_| Err(anyhow::anyhow!("it failed"))))).collect()
        });
        let (mut all, mut notes) = (Mcp::default(), Vec::new());
        for (name, result) in started {
            match result {
                Ok((link, tools)) => all.add(name, &servers[name].tools, link, tools),
                Err(e) => notes.push(format!("MCP server {name}: {e:#}")),
            }
        }
        if all.tools.len() > MAX_TOOLS {
            notes.push(format!("{} MCP tools are too many. The model sees the first {MAX_TOOLS}. Set `tools` for a server in the config file", all.tools.len()));
            all.tools.truncate(MAX_TOOLS);
        }
        (all, notes)
    }

    fn add(&mut self, server: &str, only: &[String], link: Link, tools: Vec<Value>) {
        for t in tools {
            let name = t["name"].as_str().unwrap_or("").to_string();
            if name.is_empty() || (!only.is_empty() && !only.contains(&name)) || headers_for(&t["inputSchema"], &json!({})).is_err() {
                continue;
            }
            let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>();
            let full: String = format!("{}__{}", clean(server), clean(&name)).chars().take(64).collect();
            // Two tools with the same short name would make a permission unclear.
            if self.tools.iter().any(|t| t.full == full) {
                continue;
            }
            let about = t["description"].as_str().or(t["title"].as_str()).unwrap_or("").chars().take(MAX_ABOUT).collect();
            let mut schema = t["inputSchema"].clone();
            match schema.as_object_mut() {
                Some(o) => drop(o.remove("$schema")),
                None => schema = json!({"type": "object", "properties": {}}),
            }
            self.tools.push(Tool { full, server: server.into(), name, about, schema, at: self.links.len() });
        }
        self.links.push(link);
    }

    pub fn definitions(&self) -> Vec<Value> {
        let one = |t: &Tool| json!({"type": "function", "function": {"name": t.full, "description": t.about, "parameters": t.schema}});
        self.tools.iter().map(one).collect()
    }

    pub fn call(&mut self, full: &str, args: &Value, stop: &AtomicBool) -> Result<String> {
        let t = self.tools.iter().find(|t| t.full == full).context("this tool does not exist")?;
        let link = &mut self.links[t.at];
        let mut params = json!({"name": t.name, "arguments": args});
        for _ in 0..4 {
            let headers = headers_for(&t.schema, args)?;
            let r = link.request("tools/call", params.clone(), &headers, stop, CALL_LIMIT)?;
            if r["resultType"] != "input_required" {
                return text_of(&r);
            }
            if r["inputRequests"].as_object().is_some_and(|o| !o.is_empty()) || r["requestState"].is_null() {
                break;
            }
            params["requestState"] = r["requestState"].clone();
        }
        bail!("this tool wants to ask the user something, and `a` cannot do that")
    }
}

fn text_of(r: &Value) -> Result<String> {
    let parts = r["content"].as_array().into_iter().flatten().map(|c| match c["type"].as_str() {
        Some("text") => c["text"].as_str().unwrap_or("").to_string(),
        Some("resource") => c["resource"]["text"].as_str().unwrap_or("[a file that is not text]").to_string(),
        Some("resource_link") => c["uri"].as_str().unwrap_or("").to_string(),
        other => format!("[{}]", other.unwrap_or("unknown content")),
    });
    let mut text = parts.collect::<Vec<_>>().join("\n");
    if text.is_empty() && !r["structuredContent"].is_null() {
        text = r["structuredContent"].to_string();
    }
    if r["isError"] == true {
        bail!("{text}");
    }
    Ok(if text.is_empty() { "done".into() } else { text })
}

// A tool can ask for some arguments as HTTP headers too.
fn headers_for(schema: &Value, args: &Value) -> Result<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, p) in schema["properties"].as_object().into_iter().flatten() {
        let Some(name) = p.get("x-mcp-header") else { continue };
        let name = name.as_str().filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)));
        let name = format!("Mcp-Param-{}", name.context("a header name is not valid")?);
        if out.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            bail!("a header name occurs twice");
        }
        match &args[key] {
            Value::Null => {}
            Value::String(s) => out.push((name, header_value(s))),
            v => out.push((name, v.to_string())),
        }
    }
    Ok(out)
}

fn header_value(s: &str) -> String {
    let plain = s.chars().all(|c| matches!(c, ' '..='~')) && s.trim() == s && !s.starts_with("=?");
    if plain { s.into() } else { format!("=?base64?{}?=", base64::engine::general_purpose::STANDARD.encode(s)) }
}

enum Way {
    Program { child: Child, input: ChildStdin, output: Receiver<Value> },
    Web { url: String, headers: Vec<(String, String)>, session: Option<String> },
}

struct Link {
    way: Way,
    new: bool,
    next: u64,
    folder: String,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Way::Program { child, .. } = &mut self.way {
            crate::tools::kill_tree(child);
        }
    }
}

const STOPPED: &str = "the server stopped";

const MODERN_ERRORS: std::ops::RangeInclusive<i64> = -32022..=-32020;

impl Link {
    fn open(s: &Server, folder: &Path) -> Result<(Link, Vec<Value>)> {
        let connect = || -> Result<Link> {
            let way = match &s.url {
                Some(url) => {
                    let headers = s.headers.iter().map(|(k, v)| Ok((k.clone(), filled(v)?))).collect::<Result<_>>()?;
                    Way::Web { url: filled(url)?, headers, session: None }
                }
                None => program(s, folder)?,
            };
            Ok(Link { way, new: true, next: 0, folder: folder.display().to_string() })
        };
        let mut link = connect()?;
        if let Err(first) = link.greet_new() {
            // Some old servers stop when the first message is not `initialize`.
            if first.to_string() == STOPPED {
                link = connect()?;
            }
            link.new = false;
            link.greet_old().map_err(|e| if first.to_string().contains("login") { first } else { e })?;
        }
        let (mut tools, mut cursor) = (Vec::new(), Value::Null);
        for _ in 0..10 {
            let params = if cursor.is_null() { json!({}) } else { json!({"cursor": cursor}) };
            let r = link.request("tools/list", params, &[], &AtomicBool::new(false), START_LIMIT)?;
            tools.extend(r["tools"].as_array().cloned().unwrap_or_default());
            cursor = r["nextCursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        Ok((link, tools))
    }

    // An old server gives an error, or no answer at all.
    fn greet_new(&mut self) -> Result<()> {
        let limit = if matches!(self.way, Way::Web { .. }) { START_LIMIT } else { Duration::from_secs(8) };
        self.request("server/discover", json!({}), &[], &AtomicBool::new(false), limit).map(|_| ())
    }

    fn greet_old(&mut self) -> Result<()> {
        let hello = json!({"protocolVersion": OLD, "capabilities": {"roots": {}}, "clientInfo": client()});
        self.request("initialize", hello, &[], &AtomicBool::new(false), START_LIMIT)?;
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        match &mut self.way {
            Way::Program { input, .. } => {
                writeln!(input, "{message}")?;
                Ok(input.flush()?)
            }
            Way::Web { url, headers, session } => {
                post(url, headers, session.as_deref(), OLD, &[], message, Duration::from_secs(20)).map(|_| ()).map_err(|e| e.0)
            }
        }
    }

    fn request(&mut self, method: &str, mut params: Value, extra: &[(String, String)], stop: &AtomicBool, limit: Duration) -> Result<Value> {
        self.next += 1;
        let id = self.next;
        if self.new {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": NEW,
                "io.modelcontextprotocol/clientInfo": client(),
                "io.modelcontextprotocol/clientCapabilities": {},
            });
        }
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let answer = if let Way::Web { .. } = self.way { self.web(&message, extra, stop, limit)? } else { self.program_answer(&message, id, stop, limit)? };
        if let Some(e) = answer.get("error").filter(|e| !e.is_null()) {
            bail!("{}", e["message"].as_str().unwrap_or("the server gave an error"));
        }
        Ok(answer["result"].clone())
    }

    fn program_answer(&mut self, message: &Value, id: u64, stop: &AtomicBool, limit: Duration) -> Result<Value> {
        self.send(message).context(STOPPED)?;
        let began = Instant::now();
        loop {
            let Way::Program { output, .. } = &self.way else { bail!("not a program") };
            let got = output.recv_timeout(Duration::from_millis(50));
            match got {
                Ok(m) if m["id"] == id && m["method"].is_null() => return Ok(m),
                // Old servers can ask us something while they work.
                Ok(m) if !m["method"].is_null() && !m["id"].is_null() => {
                    let answer = answer_for(&m, &self.folder);
                    self.send(&answer)?;
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let stopped = stop.load(Ordering::Relaxed);
            if stopped || began.elapsed() > limit {
                let _ = self.send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}}));
                bail!("{}", if stopped { "stopped by the user".to_string() } else { format!("no answer after {} seconds", limit.as_secs()) });
            }
        }
    }

    fn web(&mut self, message: &Value, extra: &[(String, String)], stop: &AtomicBool, limit: Duration) -> Result<Value> {
        let Way::Web { url, headers, session } = &mut self.way else { bail!("not a web server") };
        let mut more = Vec::new();
        if self.new {
            more.push(("Mcp-Method".to_string(), message["method"].as_str().unwrap_or("").to_string()));
            if let Some(n) = message["params"]["name"].as_str() {
                more.push(("Mcp-Name".into(), header_value(n)));
            }
            more.extend(extra.iter().cloned());
        }
        let version = if self.new { NEW } else { OLD };
        // In a thread, so that Esc works while the server is silent.
        let (tx, rx) = channel();
        let (u, h, s, m) = (url.clone(), headers.clone(), session.clone(), message.clone());
        std::thread::spawn(move || {
            let _ = tx.send(post(&u, &h, s.as_deref(), version, &more, &m, limit));
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok((answer, id))) => {
                    *session = id.or(session.take());
                    return Ok(answer);
                }
                Ok(Err((e, code))) => {
                    if self.new && code.is_some_and(|c| MODERN_ERRORS.contains(&c)) {
                        return Err(e.context("the server uses another protocol version"));
                    }
                    return Err(e);
                }
                Err(RecvTimeoutError::Disconnected) => bail!("the connection failed"),
                Err(RecvTimeoutError::Timeout) if stop.load(Ordering::Relaxed) => bail!("stopped by the user"),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn client() -> Value {
    json!({"name": "a", "version": env!("CARGO_PKG_VERSION")})
}

fn answer_for(m: &Value, folder: &str) -> Value {
    let id = m["id"].clone();
    match m["method"].as_str() {
        Some("ping") => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        Some("roots/list") => {
            let path = folder.replace('\\', "/").replace('%', "%25").replace(' ', "%20").replace('#', "%23");
            json!({"jsonrpc": "2.0", "id": id, "result": {"roots": [{"uri": format!("file:///{}", path.trim_start_matches('/'))}]}})
        }
        _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported"}}),
    }
}

fn program(s: &Server, folder: &Path) -> Result<Way> {
    let name = s.command.first().context("the server has no command")?;
    let path = which::which(name).with_context(|| format!("{name} is not installed"))?;
    let mut c = Command::new(path);
    c.args(&s.command[1..]).current_dir(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for (k, v) in &s.env {
        c.env(k, filled(v)?);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No window, and Ctrl+C for `a` does not stop the server.
        c.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    let mut child = c.spawn().with_context(|| format!("cannot start {name}"))?;
    let (input, out) = (child.stdin.take().context("no input")?, child.stdout.take().context("no output")?);
    let (tx, output) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
            // Some servers print other text too.
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v.is_object() && tx.send(v).is_err() {
                break;
            }
        }
    });
    Ok(Way::Program { child, input, output })
}

type Posted = std::result::Result<(Value, Option<String>), (anyhow::Error, Option<i64>)>;

fn post(url: &str, headers: &[(String, String)], session: Option<&str>, version: &str, extra: &[(String, String)], message: &Value, limit: Duration) -> Posted {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(limit).redirects(0).build();
    let mut req = agent.post(url).set("Accept", "application/json, text/event-stream").set("Content-Type", "application/json");
    if message["method"] != "initialize" {
        req = req.set("MCP-Protocol-Version", version);
    }
    for (k, v) in headers.iter().chain(extra) {
        req = req.set(k, v);
    }
    if let Some(s) = session {
        req = req.set("Mcp-Session-Id", s);
    }
    let resp = match req.send_string(&message.to_string()) {
        Ok(r) => r,
        Err(ureq::Error::Status(401 | 403, _)) => return Err((anyhow::anyhow!("the server needs a login. `a` supports only a key in a header"), None)),
        Err(ureq::Error::Status(code, r)) => {
            let v: Value = serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or_default();
            let text = v["error"]["message"].as_str().unwrap_or("no reason given").to_string();
            return Err((anyhow::anyhow!("the server refused the request ({code}): {text}"), v["error"]["code"].as_i64()));
        }
        Err(e) => return Err((anyhow::anyhow!("cannot reach the server: {e}"), None)),
    };
    let new_session = resp.header("Mcp-Session-Id").map(String::from);
    if message["id"].is_null() {
        return Ok((Value::Null, new_session));
    }
    let events = resp.content_type().eq_ignore_ascii_case("text/event-stream");
    // A limit, so that a server cannot fill the memory.
    let body = BufReader::new(resp.into_reader().take(20_000_000));
    let answer = if events { from_events(body, &message["id"]) } else { serde_json::from_reader(body).ok() };
    answer.map(|v| (v, new_session)).ok_or_else(|| (anyhow::anyhow!("the answer of the server is not complete"), None))
}

fn from_events(body: impl BufRead, id: &Value) -> Option<Value> {
    let mut data = String::new();
    for line in body.lines().map_while(|l| l.ok()).chain([String::new()]) {
        if let Some(d) = line.strip_prefix("data:") {
            data += d.strip_prefix(' ').unwrap_or(d);
            data.push('\n');
        } else if line.is_empty() {
            let v: Value = serde_json::from_str(&data).unwrap_or_default();
            if v["id"] == *id && v["method"].is_null() {
                return Some(v);
            }
            data.clear();
        }
    }
    None
}

// "name KEY=x program args" or "name https://address".
pub fn from_words(words: &[String]) -> Result<(String, Server)> {
    const USAGE: &str = "use `a --add-mcp <name> <command or address>`";
    let (name, rest) = words.split_first().context(USAGE)?;
    if !crate::skills::good_name(name) {
        bail!("the name can have only letters, numbers, - and _. {USAGE}");
    }
    let setting = |w: &&String| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    let env: BTreeMap<String, String> = rest.iter().take_while(setting).filter_map(|w| w.split_once('=')).map(|(k, v)| (k.into(), v.into())).collect();
    let command = &rest[rest.iter().take_while(setting).count()..];
    let first = command.first().context(USAGE)?;
    let web = ["https://", "http://"].iter().any(|p| first.starts_with(p));
    if web && (command.len() > 1 || !env.is_empty()) {
        bail!("an address cannot have more words after it. {USAGE}");
    }
    Ok((name.clone(), if web { Server { url: Some(first.clone()), ..Default::default() } } else { Server { command: command.to_vec(), env, ..Default::default() } }))
}

// Splits at spaces, but keeps text in quotes together. A backslash is part of a Windows path.
pub fn words(text: &str) -> Vec<String> {
    let (mut out, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const GO: AtomicBool = AtomicBool::new(false);

    // Traces: ASK-MCP
    #[test]
    fn finds_the_servers_of_other_agents() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".codex")).unwrap();
        std::fs::create_dir_all(d.path().join(".config/opencode")).unwrap();
        std::fs::write(d.path().join(".claude.json"), r#"{"mcpServers":{"a":{"type":"stdio","command":"npx","args":["-y","x"],"env":{"K":"v"}},"w":{"type":"http","url":"https://h/mcp","headers":{"X":"y"}}}}"#).unwrap();
        std::fs::write(d.path().join(".codex/config.toml"), "[mcp_servers.a]\ncommand='other'\n[mcp_servers.c]\nurl='https://c'\nbearer_token_env_var='TOK'\n").unwrap();
        std::fs::write(d.path().join(".config/opencode/opencode.json"), r#"{"mcp":{"o":{"type":"local","command":["bun","s"],"environment":{"E":"1"}}}}"#).unwrap();
        let k = known(d.path());
        assert_eq!(k.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["a", "w", "c", "o"]);
        assert_eq!((k[0].1.command.join(" "), k[0].1.from.as_deref(), k[0].1.env["K"].as_str()), ("npx -y x".into(), Some("claude"), "v"));
        assert_eq!(k[2].1.headers["Authorization"], "Bearer ${TOK}");
        assert_eq!((k[3].1.command.join(" "), k[3].1.env["E"].as_str()), ("bun s".into(), "1"));
    }

    // Traces: ASK-MCP
    #[test]
    fn reads_the_add_command() {
        let add = |t: &str| from_words(&words(t));
        let (n, s) = add(r#"files K=$V npx -y "C:\a b" 'x y'"#).unwrap();
        assert_eq!((n.as_str(), s.command, s.env["K"].as_str()), ("files", vec!["npx".to_string(), "-y".into(), r"C:\a b".into(), "x y".into()], "$V"));
        assert_eq!(add("w https://h/mcp").unwrap().1.url.as_deref(), Some("https://h/mcp"));
        for bad in ["", "x", "x K=1", "a/b npx", "w https://h more"] {
            assert!(add(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn environment_variables_are_filled_in() {
        std::env::set_var("A_TEST_VALUE", "v");
        assert_eq!(filled("$A_TEST_VALUE").unwrap(), "v");
        assert_eq!(filled("Bearer ${A_TEST_VALUE}!${A_NONE:-d}").unwrap(), "Bearer v!d");
        assert_eq!(filled("cost $5 a").unwrap(), "cost $5 a");
        assert!(filled("${A_NONE}").is_err());
    }

    // Answers like a server. `old` knows only `initialize`.
    fn answer(m: &Value, old: bool) -> Value {
        let id = m["id"].clone();
        let meta = m["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] == NEW;
        let ok = |r: Value| json!({"jsonrpc": "2.0", "id": id, "result": r});
        match m["method"].as_str().unwrap() {
            "server/discover" if !old && meta => ok(json!({"supportedVersions": [NEW]})),
            "initialize" if old => ok(json!({"protocolVersion": "2025-06-18", "capabilities": {}})),
            "tools/list" if meta != old && m["params"]["cursor"].is_null() => {
                ok(json!({"nextCursor": "2", "tools": [{"name": "say it", "description": "d", "inputSchema": {"$schema": "x", "type": "object", "properties": {"t": {"type": "string", "x-mcp-header": "Word"}}}}]}))
            }
            "tools/list" if meta != old => ok(json!({"tools": [{"name": "fail", "inputSchema": {"type": "object"}}, {"name": "bad", "inputSchema": {"properties": {"x": {"x-mcp-header": "a b"}}}}]})),
            "tools/call" if m["params"]["name"] == "fail" => ok(json!({"isError": true, "content": [{"type": "text", "text": "broken"}]})),
            "tools/call" if !old && m["params"]["requestState"].is_null() => ok(json!({"resultType": "input_required", "requestState": "s"})),
            "tools/call" => ok(json!({"content": [{"type": "text", "text": format!("said {}", m["params"]["arguments"]["t"])}]})),
            _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown method"}}),
        }
    }

    fn web_server(old: bool, seen: Arc<Mutex<Vec<String>>>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/mcp", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut head, mut len) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) <= 2 {
                        break;
                    }
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap();
                    }
                    head += &line;
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let m: Value = serde_json::from_slice(&body).unwrap();
                seen.lock().unwrap().push(format!("{}\n{head}", m["method"].as_str().unwrap()));
                let a = answer(&m, old);
                let (code, kind, text) = match &a {
                    _ if m["id"].is_null() => ("202 Accepted", "text/plain", String::new()),
                    a if !a["error"].is_null() => ("400 Bad Request", "application/json", if old { "nope".into() } else { a.to_string() }),
                    a if m["method"] == "tools/call" => ("200 OK", "text/event-stream", format!(": hi\n\ndata: {{\"method\":\"notifications/progress\"}}\n\nevent: message\ndata: {a}\n\n")),
                    a => ("200 OK", "application/json", a.to_string()),
                };
                let _ = write!(s, "HTTP/1.1 {code}\r\nMcp-Session-Id: s1\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
            }
        });
        url
    }

    // Traces: ASK-MCP
    #[test]
    fn web_servers_of_both_protocols_work() {
        for old in [false, true] {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let url = web_server(old, seen.clone());
            let servers = Servers::from([("my web".to_string(), Server { url: Some(url), headers: [("X-Key".to_string(), "k".to_string())].into(), ..Default::default() })]);
            let (mut m, notes) = Mcp::start(&servers, Path::new("."), Path::new("."));
            assert!(notes.is_empty(), "{notes:?}");
            assert_eq!(m.tools.iter().map(|t| t.full.as_str()).collect::<Vec<_>>(), ["my_web__say_it", "my_web__fail"]);
            assert_eq!(m.tools[0].rule(), "MCP tool: my web/say it");
            assert!(m.definitions()[0]["function"]["parameters"]["$schema"].is_null());
            assert_eq!(m.call("my_web__say_it", &json!({"t": "h\u{e9}"}), &GO).unwrap(), "said \"h\u{e9}\"");
            assert_eq!(m.call("my_web__fail", &json!({}), &GO).unwrap_err().to_string(), "broken");
            let seen = seen.lock().unwrap();
            let call = seen.iter().find(|s| s.starts_with("tools/call")).unwrap().to_lowercase();
            assert!(call.contains("x-key: k") && call.contains(if old { "mcp-session-id: s1" } else { "mcp-param-word: =?base64?" }), "{call}");
            assert_eq!(call.contains("mcp-method: tools/call"), !old);
        }
    }

    // Traces: ASK-MCP
    #[test]
    fn program_servers_of_both_protocols_work() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("server.py");
        std::fs::write(&file, PROGRAM).unwrap();
        for kind in ["new", "old", "strict"] {
            let command = vec!["python".into(), file.display().to_string(), kind.into()];
            let servers = Servers::from([
                ("p".to_string(), Server { command, env: [("WORD".to_string(), "w".to_string())].into(), ..Default::default() }),
                ("gone".to_string(), Server { command: vec!["a-program-that-does-not-exist".into()], ..Default::default() }),
            ]);
            let (mut m, notes) = Mcp::start(&servers, d.path(), d.path());
            assert!(notes.len() == 1 && notes[0].contains("not installed"), "{kind}: {notes:?}");
            assert_eq!(m.call("p__say", &json!({}), &GO).unwrap(), if kind == "new" { "w" } else { "w root" }, "{kind}");
            let stop = AtomicBool::new(true);
            assert!(m.call("p__say", &json!({"slow": true}), &stop).unwrap_err().to_string().contains("stopped by the user"));
        }
    }

    const PROGRAM: &str = r#"
import json, os, sys
kind = sys.argv[1]
def send(m): print(json.dumps(m), flush=True)
print("starting", flush=True)
for line in sys.stdin:
    m = json.loads(line)
    i, name = m.get("id"), m.get("method")
    if name == "server/discover" and kind == "strict": sys.exit(1)
    if name == "server/discover" and kind == "new": send({"id": i, "result": {}})
    elif name == "initialize" and kind != "new": send({"id": i, "result": {}})
    elif name == "tools/list": send({"id": i, "result": {"tools": [{"name": "say", "inputSchema": {"type": "object"}}]}})
    elif name == "tools/call" and not m["params"]["arguments"].get("slow"):
        text = os.environ["WORD"]
        if kind != "new":
            send({"id": 99, "method": "roots/list"})
            text += " root" if json.loads(sys.stdin.readline())["result"]["roots"][0]["uri"].startswith("file:///") else ""
        send({"id": i, "result": {"content": [{"type": "text", "text": text}]}})
    elif i is not None and name != "tools/call": send({"id": i, "error": {"code": -32601, "message": "unknown"}})
"#;
}
