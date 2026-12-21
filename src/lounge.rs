//! YouTube's Lounge API, as a screen ("TV") sees it: a screen ID and a
//! lounge token from YouTube, pairing codes of phones registered for it,
//! a session (bind) whose long-polled channel brings the phones' commands,
//! and messages sent back the same way.
//!
//! The API is not documented; this follows yt-cast-receiver
//! (github.com/patrickkfkan/yt-cast-receiver, v2.1.1), which follows what
//! YouTube's TV app does.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde_json::Value;

const BASE: &str = "https://www.youtube.com";
pub const THEME: &str = "cl"; // YouTube (YouTube Music is "m")

/// A message of the channel: its number (AID), name and payload.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub aid: u64,
    pub name: String,
    /// The first argument after the name (most messages have an object),
    /// Null when none.
    pub payload: Value,
    /// All arguments after the name.
    pub args: Vec<Value>,
}

impl Message {
    /// A string field of the payload ("" when missing).
    pub fn field(&self, k: &str) -> String {
        match self.payload.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(v) => v.to_string(),
        }
    }
}

/// The messages in a part of the channel: chunks of a length line and a
/// JSON array of [aid, [name, args...]]. Returns the messages and how much
/// of `text` they took (a chunk not complete yet stays for the next read).
pub fn parse_chunks(text: &str) -> (Vec<Message>, usize) {
    let mut out = Vec::new();
    let mut used = 0;
    loop {
        let rest = &text[used..];
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            used = text.len();
            break;
        }
        let skip = rest.len() - trimmed.len();
        // the length line (ignored: the JSON value is parsed instead, which
        // doesn't depend on how the length counts characters)
        let Some(nl) = trimmed.find('\n') else { break };
        if !trimmed[..nl].trim().chars().all(|c| c.is_ascii_digit()) {
            // not a length line: skip the line
            used += skip + nl + 1;
            continue;
        }
        let json = &trimmed[nl + 1..];
        let mut stream = serde_json::Deserializer::from_str(json).into_iter::<Value>();
        match stream.next() {
            Some(Ok(v)) => {
                out.extend(messages_of(&v));
                used += skip + nl + 1 + stream.byte_offset();
            }
            Some(Err(e)) if e.is_eof() => break,
            Some(Err(_)) => {
                used += skip + nl + 1;
            }
            None => break,
        }
    }
    (out, used)
}

fn messages_of(v: &Value) -> Vec<Message> {
    let Some(items) = v.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let a = item.as_array()?;
            let aid = a.first()?.as_u64()?;
            let cmd = a.get(1)?.as_array()?;
            let name = cmd.first()?.as_str()?.to_string();
            let args: Vec<Value> = cmd[1..].to_vec();
            let payload = args.first().cloned().unwrap_or(Value::Null);
            Some(Message { aid, name, payload, args })
        })
        .collect()
}

/// `s` for a URL's query.
pub fn encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

fn query(params: &[(&str, String)]) -> String {
    params.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect::<Vec<_>>().join("&")
}

/// A random hex string of `n` characters.
pub fn random_hex(n: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    while s.len() < n {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        s += &format!("{:016x}", h.finish());
    }
    s.truncate(n);
    s
}

/// A random UUID (version 4).
pub fn random_uuid() -> String {
    let h = random_hex(32);
    format!("{}-{}-4{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

/// What a screen keeps across runs, so that phones paired with it stay
/// paired.
#[derive(Debug, Clone)]
pub struct Identity {
    pub screen_id: String,
    /// The secret YouTube gives with a screen ID since December 2026; binds
    /// without it are refused ("Invalid or missing screen id secret").
    pub screen_secret: String,
    pub device_id: String,
}

/// A Lounge session of a screen.
pub struct Session {
    agent: ureq::Agent,
    poll: ureq::Agent,
    pub identity: Identity,
    pub name: String,
    pub app: String,
    lounge_token: String,
    sid: String,
    gsessionid: String,
    rid: u64,
    aid: u64,
    ofs: u64,
}

/// A new screen ID and its secret from YouTube.
pub fn generate_screen_id(agent: &ureq::Agent) -> anyhow::Result<(String, String)> {
    let body = agent
        .get(&format!("{BASE}/api/lounge/pairing/generate_screen_id?enable_screen_id_secret_generation=true"))
        .call()?
        .into_string()?;
    parse_screen_id(&body)
}

/// {"screenId": ..., "screenIdSecret": ...}
pub fn parse_screen_id(body: &str) -> anyhow::Result<(String, String)> {
    let v: Value = serde_json::from_str(body.trim()).with_context(|| format!("the screen ID: {body}"))?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    if s("screenId").is_empty() || s("screenIdSecret").is_empty() {
        bail!("YouTube gave no screen ID with a secret: {body}");
    }
    Ok((s("screenId"), s("screenIdSecret")))
}

impl Session {
    pub fn new(identity: Identity, name: &str, app: &str) -> Session {
        Session {
            agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build(),
            // the channel is held open for minutes
            poll: ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout_read(Duration::from_secs(300)).build(),
            identity,
            name: name.to_string(),
            app: app.to_string(),
            lounge_token: String::new(),
            sid: String::new(),
            gsessionid: String::new(),
            rid: 0,
            aid: 3,
            ofs: 0,
        }
    }

    fn device_info(&self) -> String {
        serde_json::json!({
            "brand": "Cast Relay", "model": "DLNA", "year": 0, "os": "Windows", "osVersion": "10.0",
            "chipset": "", "clientName": "TVHTML5", "dialAdditionalDataSupportLevel": "unsupported",
            "mdxDialServerType": "MDX_DIAL_SERVER_TYPE_UNKNOWN"
        })
        .to_string()
    }

    fn common(&self) -> Vec<(&'static str, String)> {
        vec![
            ("device", "LOUNGE_SCREEN".into()),
            ("id", self.identity.device_id.clone()),
            ("obfuscatedGaiaId", String::new()),
            ("name", self.name.clone()),
            ("app", self.app.clone()),
            ("theme", THEME.into()),
            ("capabilities", "dsp,mic,dpa,ntb".into()),
            ("cst", "m".into()),
            ("mdxVersion", "2".into()),
            ("loungeIdToken", self.lounge_token.clone()),
            ("screenIdSecret", self.identity.screen_secret.clone()),
            ("screenId", self.identity.screen_id.clone()),
            ("VER", "8".into()),
            ("v", "2".into()),
            ("zx", random_hex(12)),
            ("t", "1".into()),
        ]
    }

    /// Gets a lounge token and opens a session; returns the messages it
    /// starts with.
    pub fn begin(&mut self) -> anyhow::Result<Vec<Message>> {
        let resp = self
            .agent
            .post(&format!("{BASE}/api/lounge/pairing/get_lounge_token_batch"))
            .send_form(&[("screen_ids", &self.identity.screen_id)])
            .context("getting a lounge token")?
            .into_string()?;
        let resp: Value = serde_json::from_str(&resp).context("the lounge token")?;
        let screen = resp.pointer("/screens/0").ok_or_else(|| anyhow!("no lounge token for the screen"))?;
        self.lounge_token = screen.get("loungeToken").and_then(Value::as_str).unwrap_or("").to_string();
        if self.lounge_token.is_empty() {
            bail!("no lounge token for the screen");
        }
        self.sid.clear();
        self.gsessionid.clear();
        self.rid = 41000 + u64::from_str_radix(&random_hex(4), 16).unwrap_or(0) % 9000;
        self.aid = 3;
        self.ofs = 0;
        let mut q = self.common();
        q.push(("deviceInfo", self.device_info()));
        q.push(("RID", self.rid.to_string()));
        q.push(("CVER", "1".into()));
        self.rid += 1;
        let url = format!("{BASE}/api/lounge/bc/bind?{}", query(&q));
        let body = self.agent.post(&url).send_form(&[("count", "0")]).context("opening a session")?.into_string()?;
        let (messages, _) = parse_chunks(&body);
        self.note(&messages);
        if self.sid.is_empty() || self.gsessionid.is_empty() {
            bail!("the session gave no SID or gsessionid: {}", body.chars().take(300).collect::<String>());
        }
        Ok(messages)
    }

    /// Takes the session's IDs and the last message number from messages.
    pub fn note(&mut self, messages: &[Message]) {
        for m in messages {
            match m.name.as_str() {
                "c" => {
                    if let Some(s) = m.args.first().and_then(Value::as_str) {
                        self.sid = s.to_string();
                    }
                }
                "S" => {
                    if let Some(s) = m.args.first().and_then(Value::as_str) {
                        self.gsessionid = s.to_string();
                    }
                }
                _ => {}
            }
            self.aid = self.aid.max(m.aid);
        }
    }

    /// Registers a phone's pairing code (from its DIAL launch) for the
    /// screen.
    pub fn register_pairing_code(&self, code: &str) -> anyhow::Result<()> {
        self.agent
            .post(&format!("{BASE}/api/lounge/pairing/register_pairing_code"))
            .send_form(&[
                ("access_type", "permanent"),
                ("app", &self.app),
                ("pairing_code", code),
                ("screen_id", &self.identity.screen_id),
                ("screen_name", &self.name),
                ("device_id", &self.identity.device_id),
                ("screenIdSecret", &self.identity.screen_secret),
                ("screenId", &self.identity.screen_id),
            ])
            .context("registering the pairing code")?;
        Ok(())
    }

    /// Opens the channel: a reader of the chunks of messages until YouTube
    /// closes it (after a while; open it again then).
    pub fn channel(&self) -> anyhow::Result<impl Read> {
        let mut q = self.common();
        q.push(("RID", "rpc".into()));
        q.push(("SID", self.sid.clone()));
        q.push(("CI", "0".into()));
        q.push(("AID", self.aid.to_string()));
        q.push(("gsessionid", self.gsessionid.clone()));
        q.push(("TYPE", "xmlhttp".into()));
        let url = format!("{BASE}/api/lounge/bc/bind?{}", query(&q));
        Ok(self.poll.get(&url).call().map_err(|e| anyhow!("opening the channel: {e}"))?.into_reader())
    }

    /// Sends messages (name, fields) to the phones.
    pub fn send(&mut self, messages: &[(&str, Vec<(String, String)>)]) -> anyhow::Result<()> {
        let mut q = self.common();
        q.push(("deviceInfo", self.device_info()));
        q.push(("SID", self.sid.clone()));
        q.push(("RID", self.rid.to_string()));
        q.push(("AID", self.aid.to_string()));
        q.push(("gsessionid", self.gsessionid.clone()));
        self.rid += 1;
        let url = format!("{BASE}/api/lounge/bc/bind?{}", query(&q));
        let mut form: Vec<(String, String)> =
            vec![("count".into(), messages.len().to_string()), ("ofs".into(), self.ofs.to_string())];
        for (i, (name, fields)) in messages.iter().enumerate() {
            form.push((format!("req{i}__sc"), name.to_string()));
            for (k, v) in fields {
                form.push((format!("req{i}_{k}"), v.clone()));
            }
        }
        self.ofs += messages.len() as u64;
        let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        self.agent.post(&url).send_form(&pairs).map_err(|e| anyhow!("sending {:?}: {e}", messages.iter().map(|m| m.0).collect::<Vec<_>>()))?;
        Ok(())
    }
}

/// Reads the channel and hands each message to `on`, until it ends.
pub fn read_channel(r: impl Read, mut on: impl FnMut(Message)) -> anyhow::Result<()> {
    let mut reader = BufReader::new(r);
    let mut pending = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        pending.push_str(&line);
        let (messages, used) = parse_chunks(&pending);
        pending.drain(..used);
        for m in messages {
            on(m);
        }
    }
}

/// The payload fields of a message to send, from a JSON object.
pub fn fields(v: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(o) = v.as_object() {
        let keys: BTreeMap<_, _> = o.iter().collect();
        for (k, v) in keys {
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push((k.clone(), s));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_start() {
        let body = "123\n[[0,[\"c\",\"SIDXYZ\",\"\",8]\n]\n,[1,[\"S\",\"GSESS\"]]\n,[2,[\"loungeStatus\",{\"devices\":\"[]\",\"connectionEventDetails\":\"{}\"}]]\n]\n";
        let (m, used) = parse_chunks(body);
        assert_eq!(used, body.len());
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].name, "c");
        assert_eq!(m[0].args[0], "SIDXYZ");
        assert_eq!(m[2].name, "loungeStatus");
        assert_eq!(m[2].field("devices"), "[]");
        let mut s = Session::new(Identity { screen_id: "s".into(), screen_secret: "x".into(), device_id: "d".into() }, "n", "a");
        s.note(&m);
        assert_eq!(s.sid, "SIDXYZ");
        assert_eq!(s.gsessionid, "GSESS");
        assert_eq!(s.aid, 3); // the highest of 3 and the messages'
    }

    #[test]
    fn set_playlist() {
        let chunk = "212\n[[7,[\"setPlaylist\",{\"videoId\":\"aqz-KE-bpKQ\",\"currentTime\":\"12\",\"currentIndex\":\"0\",\"videoIds\":\"aqz-KE-bpKQ\",\"listId\":\"RQabc\"}]]]\n";
        let (m, _) = parse_chunks(chunk);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].aid, 7);
        assert_eq!(m[0].field("videoId"), "aqz-KE-bpKQ");
        assert_eq!(m[0].field("currentTime"), "12");
    }

    #[test]
    fn incomplete_chunk_waits() {
        let (m, used) = parse_chunks("40\n[[5,[\"pause\"");
        assert!(m.is_empty());
        assert_eq!(used, 0);
        let (m, _) = parse_chunks("40\n[[5,[\"pause\"]]]\n30\n[[6,[\"play\"]]]\n");
        assert_eq!(m.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["pause", "play"]);
        assert_eq!(m[0].payload, Value::Null);
    }

    #[test]
    fn noop_and_numbers() {
        let (m, _) = parse_chunks("20\n[[9,[\"noop\"]]]\n");
        assert_eq!(m[0].name, "noop");
        let (m, _) = parse_chunks("50\n[[10,[\"seekTo\",{\"newTime\":\"95\"}]]]\n");
        assert_eq!(m[0].field("newTime"), "95");
    }

    #[test]
    fn screen_ids() {
        let (id, secret) = parse_screen_id(r#"{"screenId":"abc","screenIdSecret":"c2VjcmV0"}"#).unwrap();
        assert_eq!((id.as_str(), secret.as_str()), ("abc", "c2VjcmV0"));
        assert!(parse_screen_id("g5h0dm1p84n82pkuso4vqqhbdv").is_err()); // the old plain ID
    }

    #[test]
    fn encoding() {
        assert_eq!(encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(random_hex(12).len(), 12);
        let u = random_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }
}
