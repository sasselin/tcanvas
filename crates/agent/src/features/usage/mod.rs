//! Token usage of the coding agents running in tcanvas's sessions, per session and per subagent.
//!
//! - Claude Code: `message.usage` of its transcript (`SessionInfo::agent_transcript`) and of its
//!   subagents' transcripts (`claude`), read as they grow (`tail`): never a whole file again.
//! - Codex: the requests its `PostModelRequest` hook recorded in the pane's file (`codex`).
//! - A session's conversation is the one of its coding agent (kept once the agent quit, until
//!   another one starts there); its task, what was used since its current prompt.
//! - "Today" starts at local midnight and survives a restart: each conversation seen in a session is
//!   written down for the day (`seen-<date>.jsonl` under the state folder), and on start the
//!   conversations of today's and yesterday's lists are read again, closed ones included. Only
//!   tcanvas's own sessions are ever listed, and only their agents' hooks write Codex files.
//!
//! The work runs on its own thread (`spawn`): a big transcript never delays the statuses.

pub mod claude;
pub mod clock;
pub mod codex;
pub mod tail;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use protocol::usage::add_model_tokens;
use protocol::{AgentEvent, DayUsage, ModelRequest, ModelTokens, SessionUsage, SubagentUsage, Tokens, UsageSource};
use serde_json::{Value, json};

use tail::Tail;

/// Between two reads when nothing is left to read.
const TICK: Duration = Duration::from_secs(2);
/// Between two reads while a big file is still being read.
const BUSY_TICK: Duration = Duration::from_millis(100);
/// Most bytes read from one file at a time; a longer line is skipped (`Tail`).
const FILE_BUDGET: usize = 16 * 1024 * 1024;
/// Most bytes read per tick, all files together.
const TICK_BUDGET: usize = 64 * 1024 * 1024;
/// The lists of seen conversations, and the Codex files, are removed this long after their last
/// change.
const KEEP_FILES: Duration = Duration::from_secs(7 * 24 * 3600);
/// A list larger than this is not read (it was not written by us).
const MAX_SEEN_BYTES: u64 = 8 * 1024 * 1024;

/// The folder of the usage files: `~/.local/state/tcanvas/usage` (`TCANVAS_TEST_HOME` replaces the
/// home).
pub fn state_dir() -> PathBuf {
    let home = std::env::var("TCANVAS_TEST_HOME").ok().filter(|h| !h.is_empty()).or_else(|| std::env::var("HOME").ok()).unwrap_or_else(|| "/".into());
    Path::new(&home).join(".local/state/tcanvas/usage")
}

/// What the status loop knows of a session at each observation.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Live {
    pub session: String,
    /// The coding agent in the foreground, when it is one whose usage is read and its hooks told
    /// its session id.
    pub source: Option<UsageSource>,
    pub agent_session: Option<String>,
    pub transcript: Option<String>,
    pub cwd: Option<String>,
    /// When the pane's last prompt was submitted (Unix ms).
    pub prompt_at_ms: Option<u64>,
}

impl Live {
    pub fn of(info: &protocol::SessionInfo) -> Live {
        let source = info.command.as_deref().and_then(source_of).filter(|_| info.agent_session_id.is_some());
        Live {
            session: info.session.clone(),
            source,
            agent_session: info.agent_session_id.clone().filter(|_| source.is_some()),
            transcript: info.agent_transcript.clone().filter(|_| source == Some(UsageSource::ClaudeCode)),
            cwd: info.cwd.clone(),
            prompt_at_ms: prompt_at_ms(info.agent_prompt_mark.as_deref()),
        }
    }
}

/// Which agent a command line runs, among those whose usage is read.
pub fn source_of(cmdline: &str) -> Option<UsageSource> {
    cmdline.split_whitespace().take(3).find_map(|arg| {
        let name = arg.rsplit('/').next().unwrap_or(arg);
        match name.split_once('.').map_or(name, |(stem, _)| stem) {
            "claude" => Some(UsageSource::ClaudeCode),
            "codex" => Some(UsageSource::Codex),
            _ => None,
        }
    })
}

/// The time of a prompt mark (`agent_hooks::mark_token`: nanoseconds, then the hook's pid).
pub fn prompt_at_ms(mark: Option<&str>) -> Option<u64> {
    let nanos: u128 = mark?.split_once('-')?.0.parse().ok()?;
    u64::try_from(nanos / 1_000_000).ok().filter(|ms| *ms > 0)
}

/// Runs the ledger on its own thread: give it the sessions at each observation (`try_send`: while
/// it is busy, the newer observations are dropped, never queued); `emit` gets its events.
pub fn spawn(emit: impl Fn(&AgentEvent) + Send + 'static) -> SyncSender<Vec<Live>> {
    let (tx, rx) = mpsc::sync_channel::<Vec<Live>>(1);
    thread::spawn(move || {
        let mut ledger = Ledger::new(state_dir(), clock::now_ms());
        let mut live = Vec::new();
        let mut wait = Duration::ZERO;
        loop {
            match rx.recv_timeout(wait) {
                Ok(l) => live = l,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(l) = rx.try_recv() {
                live = l;
            }
            let now = clock::now_ms();
            ledger.update_live(&live, now);
            let more = ledger.read();
            for ev in ledger.events(now) {
                emit(&ev);
            }
            wait = if more { BUSY_TICK } else { TICK };
        }
    });
    tx
}

type Key = (UsageSource, String);

#[derive(Clone, Debug)]
struct Record {
    at_ms: u64,
    model: usize,
    tokens: Tokens,
    subagent: Option<usize>,
    /// The file it was read from (`NO_FILE`: a Codex file, whose lines have their own ids).
    file: usize,
}

const NO_FILE: usize = usize::MAX;

#[derive(Debug)]
struct Sub {
    id: String,
    agent_type: Option<String>,
}

#[derive(Debug)]
struct FileTrack {
    tail: Tail,
    subagent: Option<usize>,
}

/// One coding agent conversation and its subagents.
#[derive(Debug)]
struct Conversation {
    /// The tcanvas session it was seen in (empty: none known, a Codex file read before).
    session: String,
    cwd: Option<String>,
    transcript: Option<PathBuf>,
    files: Vec<FileTrack>,
    models: Vec<String>,
    records: Vec<Record>,
    by_id: HashMap<String, usize>,
    subagents: Vec<Sub>,
    /// Records added since the last events (their indexes).
    fresh: Vec<usize>,
    /// Its files are not all read yet (or not even once).
    pending: bool,
}

impl Conversation {
    fn new(session: &str, cwd: Option<String>, transcript: Option<PathBuf>) -> Conversation {
        let transcript_is_some = transcript.is_some();
        Conversation {
            session: session.to_string(),
            cwd,
            transcript,
            files: Vec::new(),
            models: Vec::new(),
            records: Vec::new(),
            by_id: HashMap::new(),
            subagents: Vec::new(),
            fresh: Vec::new(),
            pending: transcript_is_some,
        }
    }

    fn model_index(&mut self, model: &str) -> usize {
        match self.models.iter().position(|m| m == model) {
            Some(i) => i,
            None => {
                self.models.push(model.to_string());
                self.models.len() - 1
            }
        }
    }

    fn subagent_index(&mut self, id: &str, agent_type: Option<String>) -> usize {
        match self.subagents.iter().position(|s| s.id == id) {
            Some(i) => {
                if self.subagents[i].agent_type.is_none() {
                    self.subagents[i].agent_type = agent_type;
                }
                i
            }
            None => {
                self.subagents.push(Sub { id: id.to_string(), agent_type });
                self.subagents.len() - 1
            }
        }
    }

    /// A request: a new one, or a later line of one already read (its count is the latest).
    fn add(&mut self, id: String, at_ms: u64, model: &str, tokens: Tokens, subagent: Option<usize>, file: usize) {
        let model = self.model_index(model);
        if let Some(&i) = self.by_id.get(&id) {
            let r = &mut self.records[i];
            let changed = r.tokens != tokens;
            (r.tokens, r.model, r.at_ms) = (tokens, model, r.at_ms.max(at_ms));
            // Its final count is sent again (`events` sends each request once per call).
            if changed && !self.fresh.contains(&i) {
                self.fresh.push(i);
            }
            return;
        }
        self.records.push(Record { at_ms, model, tokens, subagent, file });
        self.by_id.insert(id, self.records.len() - 1);
        self.fresh.push(self.records.len() - 1);
    }

    /// A file read again from its start: what it gave before is forgotten.
    fn forget_file(&mut self, file: usize) {
        let keep: Vec<bool> = self.records.iter().map(|r| r.file != file).collect();
        let mut new_index = vec![None; self.records.len()];
        let mut kept = Vec::new();
        for (i, r) in self.records.drain(..).enumerate() {
            if keep[i] {
                new_index[i] = Some(kept.len());
                kept.push(r);
            }
        }
        self.records = kept;
        self.by_id = self.by_id.drain().filter_map(|(id, i)| new_index[i].map(|n| (id, n))).collect();
        self.fresh = self.fresh.iter().filter_map(|i| new_index[*i]).collect();
    }

    /// Reads what was added to the transcript and its subagents' since the last read. `spent`:
    /// bytes read this tick so far. Returns whether something is left to read.
    fn read_claude(&mut self, spent: &mut usize) -> bool {
        let Some(transcript) = self.transcript.clone() else { return false };
        if self.files.is_empty() {
            self.files.push(FileTrack { tail: Tail::new(&transcript), subagent: None });
        }
        let dir = claude::subagents_dir(&transcript);
        for (id, path) in claude::subagent_files(&dir) {
            if !self.files.iter().any(|f| f.tail.path() == path) {
                let sub = self.subagent_index(&id, claude::subagent_type(&dir, &id));
                self.files.push(FileTrack { tail: Tail::new(path), subagent: Some(sub) });
            }
        }
        // A type written after the transcript appeared.
        for i in 0..self.subagents.len() {
            if self.subagents[i].agent_type.is_none() && self.subagents[i].id != "sidechain" {
                self.subagents[i].agent_type = claude::subagent_type(&dir, &self.subagents[i].id);
            }
        }
        let mut more = false;
        for file in 0..self.files.len() {
            if *spent >= TICK_BUDGET {
                self.pending = true;
                return true;
            }
            let mut got = Vec::new();
            let Ok(progress) = self.files[file].tail.read(FILE_BUDGET, |line| got.extend(claude::request_of(line))) else { continue };
            *spent += progress.bytes;
            more |= progress.more;
            if progress.restarted {
                self.forget_file(file);
            }
            let owner = self.files[file].subagent;
            for r in got {
                let sub = owner.or_else(|| r.sidechain.as_deref().map(|id| self.subagent_index(id, None)));
                self.add(r.id, r.at_ms, &r.model, r.tokens, sub, file);
            }
        }
        self.pending = more;
        more
    }

    fn totals(&self, keep: impl Fn(&Record) -> bool) -> Vec<ModelTokens> {
        let mut out = Vec::new();
        for r in self.records.iter().filter(|r| keep(r)) {
            add_model_tokens(&mut out, &self.models[r.model], &r.tokens);
        }
        out
    }

    fn usage(&self, session: &str, key: &Key, task_since: Option<u64>) -> SessionUsage {
        let in_task = |r: &Record| task_since.is_some_and(|t| r.at_ms >= t);
        let latest = |sub: Option<usize>| self.records.iter().filter(|r| r.subagent == sub).max_by_key(|r| r.at_ms);
        let subagents = (0..self.subagents.len())
            .filter(|i| self.records.iter().any(|r| r.subagent == Some(*i)))
            .map(|i| {
                let last = latest(Some(i));
                SubagentUsage {
                    id: self.subagents[i].id.clone(),
                    agent_type: self.subagents[i].agent_type.clone(),
                    model: last.map(|r| self.models[r.model].clone()),
                    total: self.totals(|r| r.subagent == Some(i)),
                    task: self.totals(|r| r.subagent == Some(i) && in_task(r)),
                    last_at_ms: last.map_or(0, |r| r.at_ms),
                }
            })
            .collect();
        SessionUsage {
            session: session.to_string(),
            source: key.0,
            agent_session: key.1.clone(),
            model: latest(None).map(|r| self.models[r.model].clone()),
            conversation: self.totals(|_| true),
            task: task_since.map(|_| self.totals(in_task)),
            task_since_ms: task_since,
            subagents,
            recent: Vec::new(),
        }
    }

    fn last_at(&self) -> u64 {
        self.records.iter().map(|r| r.at_ms).max().unwrap_or(0)
    }
}

/// A tcanvas session followed now.
#[derive(Debug, Default)]
struct Track {
    key: Option<Key>,
    task_since: Option<u64>,
    /// The pane's prompt mark when its conversation changed: not the new conversation's.
    stale_prompt: Option<u64>,
    /// The last `Usage` sent, without its `recent`.
    sent: Option<SessionUsage>,
}

/// Every conversation known, and what was last sent of them.
pub struct Ledger {
    state: PathBuf,
    conversations: HashMap<Key, Conversation>,
    sessions: HashMap<String, Track>,
    /// The session each Codex conversation was seen in, and its folder.
    codex_sessions: HashMap<String, (String, Option<String>)>,
    /// The last conversation each session had, from the lists of the previous days.
    last_of_session: HashMap<String, Key>,
    codex: HashMap<PathBuf, Tail>,
    /// What was written to the day's list (`day`, the conversation, its session).
    written: HashSet<(String, Key, String)>,
    /// When the ledger started: requests older than a minute before are not sent as recent.
    started_ms: u64,
    today_sent: Option<(String, u64, Vec<DayUsage>)>,
}

impl Ledger {
    /// A ledger reading again the conversations listed today and yesterday under `state`.
    pub fn new(state: PathBuf, now_ms: u64) -> Ledger {
        let mut ledger = Ledger {
            state,
            conversations: HashMap::new(),
            sessions: HashMap::new(),
            codex_sessions: HashMap::new(),
            last_of_session: HashMap::new(),
            codex: HashMap::new(),
            written: HashSet::new(),
            started_ms: now_ms,
            today_sent: None,
        };
        ledger.remove_old_files();
        let (today, start) = clock::local_day(now_ms);
        let (yesterday, _) = clock::local_day(start.saturating_sub(1));
        for day in [yesterday, today] {
            ledger.load_seen(&day);
        }
        ledger
    }

    fn seen_file(&self, day: &str) -> PathBuf {
        self.state.join(format!("seen-{day}.jsonl"))
    }

    fn load_seen(&mut self, day: &str) {
        let path = self.seen_file(day);
        // `append` may leave a list a line over its cap.
        if !fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 2 * MAX_SEEN_BYTES) {
            return;
        }
        let Ok(text) = fs::read_to_string(&path) else { return };
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(source) = v.get("source").and_then(|s| serde_json::from_value::<UsageSource>(s.clone()).ok()) else { continue };
            let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string).filter(|s| !s.is_empty());
            let (Some(agent_session), Some(session)) = (text("agent_session"), text("session")) else { continue };
            let key = (source, agent_session.clone());
            self.written.insert((day.to_string(), key.clone(), session.clone()));
            self.last_of_session.insert(session.clone(), key.clone());
            match source {
                UsageSource::ClaudeCode => {
                    let Some(transcript) = text("transcript").and_then(|t| transcript_path(&t)) else { continue };
                    self.conversations.entry(key).or_insert_with(|| Conversation::new(&session, text("cwd"), Some(transcript)));
                }
                UsageSource::Codex => {
                    self.codex_sessions.insert(agent_session, (session, text("cwd")));
                }
            }
        }
    }

    /// Lists and Codex files untouched for a week go.
    fn remove_old_files(&self) {
        for dir in [self.state.clone(), codex::dir(&self.state)] {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for e in entries.filter_map(Result::ok) {
                let name = e.file_name().to_string_lossy().into_owned();
                let ours = (name.starts_with("seen-") || dir != self.state) && name.ends_with(".jsonl");
                let old = e.metadata().ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > KEEP_FILES);
                if ours && old {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }

    /// The sessions as observed now: their conversations are followed, written to the day's list.
    pub fn update_live(&mut self, live: &[Live], now_ms: u64) {
        let (day, _) = clock::local_day(now_ms);
        self.sessions.retain(|s, _| live.iter().any(|l| &l.session == s));
        for l in live {
            let key = match (l.source, &l.agent_session) {
                (Some(source), Some(id)) => Some((source, id.clone())),
                _ => None,
            };
            let transcript = l.transcript.as_deref().and_then(transcript_path);
            let key = key.filter(|k| k.0 == UsageSource::Codex || transcript.is_some());
            let track = self.sessions.entry(l.session.clone()).or_default();
            // Another conversation in the pane: the prompt mark left there was the previous one's,
            // until the new conversation submits its own.
            if let (Some(old), Some(new)) = (&track.key, &key)
                && old != new
            {
                track.stale_prompt = l.prompt_at_ms;
                track.task_since = None;
            }
            if l.prompt_at_ms.is_some() && l.prompt_at_ms != track.stale_prompt {
                track.task_since = l.prompt_at_ms;
            }
            let Some(key) = key else {
                // No agent now: the last conversation stays, or the one of the day's list.
                if track.key.is_none() {
                    track.key = self.last_of_session.get(&l.session).cloned();
                }
                continue;
            };
            track.key = Some(key.clone());
            let conversation = self.conversations.entry(key.clone()).or_insert_with(|| Conversation::new(&l.session, l.cwd.clone(), transcript.clone()));
            conversation.session = l.session.clone();
            if conversation.cwd.is_none() {
                conversation.cwd = l.cwd.clone();
            }
            if conversation.transcript.is_none() {
                conversation.transcript = transcript.clone();
            }
            if key.0 == UsageSource::Codex {
                self.codex_sessions.insert(key.1.clone(), (l.session.clone(), l.cwd.clone()));
            }
            self.last_of_session.insert(l.session.clone(), key.clone());
            if self.written.insert((day.clone(), key.clone(), l.session.clone())) {
                let line = json!({
                    "source": key.0,
                    "agent_session": key.1,
                    "session": l.session,
                    "cwd": l.cwd,
                    "transcript": transcript.as_ref().map(|t| t.to_string_lossy().into_owned()),
                });
                let _ = codex::append(&self.seen_file(&day), &line.to_string(), MAX_SEEN_BYTES);
            }
        }
    }

    /// Reads what was added to every file. Returns whether something is left for the next tick.
    pub fn read(&mut self) -> bool {
        let mut spent = 0;
        let mut more = false;
        for conversation in self.conversations.values_mut() {
            more |= conversation.read_claude(&mut spent);
        }
        more | self.read_codex(&mut spent)
    }

    fn read_codex(&mut self, spent: &mut usize) -> bool {
        let dir = codex::dir(&self.state);
        let mut files: Vec<PathBuf> = fs::read_dir(&dir).map(|e| e.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect()).unwrap_or_default();
        files.sort();
        self.codex.retain(|p, _| files.contains(p));
        let mut more = false;
        for path in files {
            if *spent >= TICK_BUDGET {
                return true;
            }
            let tail = self.codex.entry(path.clone()).or_insert_with(|| Tail::new(&path));
            let mut got = Vec::new();
            let Ok(progress) = tail.read(FILE_BUDGET, |line| got.extend(codex::request_of(line))) else { continue };
            *spent += progress.bytes;
            more |= progress.more;
            for r in got {
                let key = (UsageSource::Codex, r.session.clone());
                let (session, cwd) = self.codex_sessions.get(&r.session).cloned().unwrap_or_else(|| (String::new(), r.cwd.clone()));
                let conversation = self.conversations.entry(key).or_insert_with(|| Conversation::new(&session, cwd.or(r.cwd.clone()), None));
                let sub = r.subagent.as_deref().map(|id| conversation.subagent_index(id, r.subagent_type.clone()));
                conversation.add(r.id, r.at_ms, &r.model, r.tokens, sub, NO_FILE);
            }
        }
        more
    }

    /// What changed since the last call: a `Usage` per session whose numbers changed or that made
    /// requests, and `UsageToday` when the day's totals changed.
    pub fn events(&mut self, now_ms: u64) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        // Only the last minute's requests are recent: never a transcript read again, nor one read
        // for the first time.
        let recent_from = now_ms.max(self.started_ms).saturating_sub(60_000);
        let mut names: Vec<&String> = self.sessions.keys().collect();
        names.sort();
        let names: Vec<String> = names.into_iter().cloned().collect();
        let mut drained: HashSet<Key> = HashSet::new();
        for name in names {
            let track = self.sessions.get_mut(&name).expect("listed");
            let Some(key) = track.key.clone() else { continue };
            let Some(conversation) = self.conversations.get_mut(&key) else { continue };
            let usage = conversation.usage(&name, &key, track.task_since);
            let mut fresh = if drained.insert(key.clone()) { std::mem::take(&mut conversation.fresh) } else { Vec::new() };
            fresh.sort_unstable();
            fresh.dedup();
            let mut recent: Vec<ModelRequest> = fresh
                .iter()
                .filter_map(|i| conversation.records.get(*i))
                .filter(|r| r.at_ms >= recent_from)
                .map(|r| ModelRequest { at_ms: r.at_ms, model: conversation.models[r.model].clone(), subagent: r.subagent.map(|s| conversation.subagents[s].id.clone()), tokens: r.tokens })
                .collect();
            recent.sort_by_key(|r| r.at_ms);
            let cut = recent.len().saturating_sub(protocol::usage::MAX_RECENT);
            recent.drain(..cut);
            if track.sent.as_ref() != Some(&usage) || !recent.is_empty() {
                track.sent = Some(usage.clone());
                out.push(AgentEvent::Usage(Box::new(SessionUsage { recent, ..usage })));
            }
        }
        for conversation in self.conversations.values_mut() {
            conversation.fresh.clear();
        }
        let (day, start) = clock::local_day(now_ms);
        // Conversations of the previous days that no session follows: done with.
        let followed: HashSet<Key> = self.sessions.values().filter_map(|t| t.key.clone()).collect();
        self.conversations.retain(|k, c| followed.contains(k) || c.pending || c.last_at() >= start);
        let mut today: Vec<DayUsage> = Vec::new();
        // A request is counted once even when another transcript copied it (a resumed or forked
        // conversation).
        let mut counted: HashSet<&str> = HashSet::new();
        let mut keys: Vec<&Key> = self.conversations.keys().collect();
        keys.sort_by(|a, b| (a.0 as u8, &a.1).cmp(&(b.0 as u8, &b.1)));
        for key in keys {
            let c = &self.conversations[key];
            let mut ids: Vec<(&String, &usize)> = c.by_id.iter().collect();
            ids.sort_by_key(|(_, i)| **i);
            let mut tokens = Vec::new();
            for (id, &i) in ids {
                let r = &c.records[i];
                if r.at_ms >= start && counted.insert(id.as_str()) {
                    add_model_tokens(&mut tokens, &c.models[r.model], &r.tokens);
                }
            }
            if tokens.is_empty() {
                continue;
            }
            match today.iter_mut().find(|d| d.session == c.session && d.source == key.0) {
                Some(d) => {
                    for m in &tokens {
                        add_model_tokens(&mut d.tokens, &m.model, &m.tokens);
                    }
                    if d.cwd.is_none() {
                        d.cwd = c.cwd.clone();
                    }
                }
                None => today.push(DayUsage { session: c.session.clone(), source: key.0, cwd: c.cwd.clone(), tokens }),
            }
        }
        for d in &mut today {
            d.tokens.sort_by(|a, b| a.model.cmp(&b.model));
        }
        today.sort_by(|a, b| (&a.session, a.source as u8).cmp(&(&b.session, b.source as u8)));
        let now = (day, start, today);
        if self.today_sent.as_ref() != Some(&now) {
            out.push(AgentEvent::UsageToday { day: now.0.clone(), since_ms: now.1, sessions: now.2.clone() });
            self.today_sent = Some(now);
        }
        out
    }
}

/// A transcript path given by a hook: absolute, a `.jsonl` file (never a device, a folder, nor
/// anything else a pane could name).
fn transcript_path(path: &str) -> Option<PathBuf> {
    let p = PathBuf::from(path);
    (p.is_absolute() && p.extension().is_some_and(|x| x == "jsonl") && !p.components().any(|c| matches!(c, std::path::Component::ParentDir))).then_some(p)
}

#[cfg(test)]
mod tests;
