use super::*;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tcanvas-usage-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn iso(ms: u64) -> String {
    let (date, start) = clock::day_with_offset(ms, 0);
    let s = (ms - start) / 1000;
    format!("{date}T{:02}:{:02}:{:02}.{:03}Z", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

fn answer(id: &str, model: &str, at_ms: u64, input: u64, output: u64) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"model":"{model}","id":"{id}","role":"assistant","usage":{{"input_tokens":{input},"output_tokens":{output},"cache_read_input_tokens":100,"cache_creation_input_tokens":10}}}},"timestamp":"{}"}}"#,
        iso(at_ms)
    )
}

fn append(path: &Path, lines: &[String]) {
    use std::io::Write;
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
}

fn claude(session: &str, agent: &str, transcript: &Path, prompt_at_ms: Option<u64>) -> Live {
    Live {
        session: session.into(),
        source: Some(UsageSource::ClaudeCode),
        agent_session: Some(agent.into()),
        transcript: Some(transcript.to_string_lossy().into_owned()),
        cwd: Some("/home/me/shop".into()),
        prompt_at_ms,
    }
}

fn usages(events: &[AgentEvent]) -> Vec<&SessionUsage> {
    events.iter().filter_map(|e| if let AgentEvent::Usage(u) = e { Some(u.as_ref()) } else { None }).collect()
}

fn today(events: &[AgentEvent]) -> Option<&Vec<DayUsage>> {
    events.iter().find_map(|e| if let AgentEvent::UsageToday { sessions, .. } = e { Some(sessions) } else { None })
}

fn tick(ledger: &mut Ledger, live: &[Live], now: u64) -> Vec<AgentEvent> {
    ledger.update_live(live, now);
    while ledger.read() {}
    ledger.events(now)
}

#[test]
fn a_claude_conversation_counts_its_requests_once_and_its_subagents() {
    let root = temp("claude");
    let state = root.join("state");
    let now = clock::now_ms();
    let transcript = root.join("s1.jsonl");
    // Two lines of one answer (the last one says the final count), then another answer.
    append(&transcript, &[answer("m1", "claude-opus-5-5", now - 5000, 3, 10), answer("m1", "claude-opus-5-5", now - 5000, 3, 40), answer("m2", "claude-opus-5-5", now - 1000, 1, 5)]);
    let subagents = claude::subagents_dir(&transcript);
    fs::create_dir_all(&subagents).unwrap();
    fs::write(subagents.join("agent-a1.meta.json"), r#"{"agentType":"Explore"}"#).unwrap();
    append(&subagents.join("agent-a1.jsonl"), &[answer("s1", "claude-haiku-5-5", now - 2000, 7, 7)]);

    let mut ledger = Ledger::new(state.clone(), now);
    let live = [claude("tc_a", "c1", &transcript, Some(now - 3000))];
    let events = tick(&mut ledger, &live, now);
    let u = usages(&events);
    assert_eq!(u.len(), 1);
    let u = u[0];
    assert_eq!((u.session.as_str(), u.agent_session.as_str(), u.model.as_deref()), ("tc_a", "c1", Some("claude-opus-5-5")));
    let opus = u.conversation.iter().find(|m| m.model == "claude-opus-5-5").unwrap();
    assert_eq!(opus.tokens, Tokens { input: 4, output: 45, cache_read: 200, cache_write: 20 }, "the first answer once, at its last count");
    assert_eq!(u.subagents.len(), 1);
    assert_eq!((u.subagents[0].id.as_str(), u.subagents[0].agent_type.as_deref(), u.subagents[0].model.as_deref()), ("a1", Some("Explore"), Some("claude-haiku-5-5")));
    // The task started 3 s ago: the second answer and the subagent's.
    let task = protocol::usage::sum_tokens(u.task.as_ref().unwrap());
    assert_eq!((task.input, task.output), (8, 12));
    assert_eq!(u.recent.len(), 3, "requests of the last minute are recent");

    // Nothing new: nothing sent, the day's totals were already.
    let events = tick(&mut ledger, &live, now);
    assert!(usages(&events).is_empty() && today(&events).is_none(), "{events:?}");

    // A new answer, read from where the last read stopped.
    append(&transcript, &[answer("m3", "claude-sonnet-5-5", now, 2, 2)]);
    let events = tick(&mut ledger, &live, now + 10);
    let u = usages(&events)[0];
    assert_eq!(u.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(u.recent.len(), 1);
    assert_eq!(u.recent[0].tokens.input, 2);
    let day = today(&events).unwrap();
    assert_eq!(day.len(), 1);
    assert_eq!((day[0].session.as_str(), day[0].cwd.as_deref()), ("tc_a", Some("/home/me/shop")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn today_survives_a_restart_and_a_closed_terminal() {
    let root = temp("restart");
    let state = root.join("state");
    let now = clock::now_ms();
    let (_, midnight) = clock::local_day(now);
    let transcript = root.join("s2.jsonl");
    let yesterday = midnight.saturating_sub(3_600_000);
    append(&transcript, &[answer("old", "claude-opus-5-5", yesterday, 1000, 1000), answer("new", "claude-opus-5-5", now - 1000, 1, 1)]);
    let mut ledger = Ledger::new(state.clone(), now);
    tick(&mut ledger, &[claude("tc_b", "c2", &transcript, None)], now);
    drop(ledger);

    // The app and its agent start again; the terminal is gone.
    let mut ledger = Ledger::new(state.clone(), now);
    let events = tick(&mut ledger, &[], now);
    let day = today(&events).unwrap();
    assert_eq!(day.len(), 1);
    let tokens = protocol::usage::sum_tokens(&day[0].tokens);
    assert_eq!((day[0].session.as_str(), tokens.input), ("tc_b", 1), "yesterday's request is not today's");

    // The terminal is still there, its agent gone: it gets its last conversation back, old
    // requests not sent as recent.
    let mut ledger = Ledger::new(state, now + 120_000);
    let events = tick(&mut ledger, &[Live { session: "tc_b".into(), ..Live::default() }], now + 120_000);
    let u = usages(&events)[0];
    assert_eq!((u.agent_session.as_str(), protocol::usage::sum_tokens(&u.conversation).input, u.recent.len()), ("c2", 1001, 0));
    assert_eq!(u.task, None, "no prompt known");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn codex_requests_come_from_the_pane_files() {
    let root = temp("codex");
    let state = root.join("state");
    let now = clock::now_ms();
    let file = codex::pane_file(&state, "%3").unwrap();
    let payload = |session: &str, agent: Option<&str>| {
        let mut p = json!({"session_id": session, "model": "gpt-5-codex", "cwd": "/home/me/api", "token_usage": {"input_tokens": 100, "cached_input_tokens": 60, "output_tokens": 9}});
        if let Some(a) = agent {
            p["agent_id"] = json!(a);
        }
        p
    };
    for (i, (s, a)) in [("x1", None), ("x1", Some("w1")), ("other", None)].into_iter().enumerate() {
        codex::append(&file, &codex::line_of(&payload(s, a), now - 1000, i as u32).unwrap(), codex::MAX_FILE_BYTES).unwrap();
    }
    let mut ledger = Ledger::new(state.clone(), now);
    let live = [Live { session: "tc_c".into(), source: Some(UsageSource::Codex), agent_session: Some("x1".into()), cwd: Some("/home/me/api".into()), ..Live::default() }];
    let events = tick(&mut ledger, &live, now);
    let u = usages(&events)[0];
    assert_eq!((u.source, u.model.as_deref()), (UsageSource::Codex, Some("gpt-5-codex")));
    assert_eq!(protocol::usage::sum_tokens(&u.conversation), Tokens { input: 80, output: 18, cache_read: 120, cache_write: 0 });
    assert_eq!(u.subagents.len(), 1);
    // The conversation of no known session still counts today, by its folder.
    let day = today(&events).unwrap();
    let unknown = day.iter().find(|d| d.session.is_empty()).unwrap();
    assert_eq!(unknown.cwd.as_deref(), Some("/home/me/api"));

    // The file cut to its newer half is read again: nothing counted twice.
    let text = fs::read_to_string(&file).unwrap();
    let last = text.lines().last().unwrap().to_string();
    fs::write(&file, format!("{last}\n")).unwrap();
    let events = tick(&mut ledger, &live, now);
    assert!(usages(&events).is_empty(), "{events:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sessions_and_prompts_read_from_the_status() {
    assert_eq!(source_of("claude --resume"), Some(UsageSource::ClaudeCode));
    assert_eq!(source_of("node /usr/lib/node_modules/@openai/codex/bin/codex.js"), Some(UsageSource::Codex));
    assert_eq!(source_of("gemini"), None);
    assert_eq!(source_of("vim notes.md"), None);
    assert_eq!(prompt_at_ms(Some("1700000000123456789-42")), Some(1_700_000_000_123));
    assert_eq!(prompt_at_ms(Some("junk")), None);
    assert_eq!(prompt_at_ms(None), None);
    let info = protocol::SessionInfo {
        session: "tc_a".into(),
        status: protocol::TermStatus::Running,
        waiting_for: None,
        message_to: None,
        command: Some("claude".into()),
        cwd: Some("/w".into()),
        last_exit: None,
        last_duration_secs: None,
        tail: vec![],
        agent_session_id: Some("s".into()),
        agent_transcript: Some("/t.jsonl".into()),
        last_prompt: None,
        agent_prompt_mark: Some("2000000-1".into()),
        agent_turn_mark: None,
        agent_prompt_head: None,
        agent_turn_head: None,
    };
    let live = Live::of(&info);
    assert_eq!((live.source, live.agent_session.as_deref(), live.transcript.as_deref(), live.prompt_at_ms), (Some(UsageSource::ClaudeCode), Some("s"), Some("/t.jsonl"), Some(2)));
    let live = Live::of(&protocol::SessionInfo { command: Some("bash".into()), ..info });
    assert_eq!((live.source, live.agent_session), (None, None), "not an agent whose usage is read");
}

#[test]
fn only_absolute_jsonl_paths_are_transcripts() {
    assert!(transcript_path("/home/me/.claude/projects/x/s.jsonl").is_some());
    for bad in ["s.jsonl", "/dev/zero", "/home/me/../etc/x.jsonl", "/home/me/s.json", ""] {
        assert!(transcript_path(bad).is_none(), "{bad}");
    }
}
