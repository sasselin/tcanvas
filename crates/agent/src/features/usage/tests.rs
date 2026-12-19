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
        background: Default::default(),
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

#[test]
fn recent_is_the_last_minute_and_a_later_line_of_a_request_is_sent_again() {
    let root = temp("recent");
    let now = clock::now_ms();
    let transcript = root.join("s3.jsonl");
    // An answer of ten minutes ago, and the first line of one now.
    append(&transcript, &[answer("old", "claude-opus-5-5", now - 600_000, 1, 1), answer("m1", "claude-opus-5-5", now, 1, 3)]);
    let mut ledger = Ledger::new(root.join("state"), now - 3_600_000);
    let live = [claude("tc_r", "c3", &transcript, None)];
    let events = tick(&mut ledger, &live, now);
    let recent: Vec<u64> = usages(&events)[0].recent.iter().map(|r| r.tokens.output).collect();
    assert_eq!(recent, [3], "only the last minute's, though the ledger started an hour ago");
    // The answer's last line: its final count is sent.
    append(&transcript, &[answer("m1", "claude-opus-5-5", now, 1, 30)]);
    let events = tick(&mut ledger, &live, now + 10);
    let recent: Vec<u64> = usages(&events)[0].recent.iter().map(|r| r.tokens.output).collect();
    assert_eq!(recent, [30]);
    // The transcript rewritten: read again, nothing old sent as recent, nothing counted twice.
    let text = fs::read_to_string(&transcript).unwrap();
    fs::write(&transcript, "").unwrap();
    tick(&mut ledger, &live, now + 20);
    fs::write(&transcript, &text).unwrap();
    let events = tick(&mut ledger, &live, now + 120_000);
    let u = usages(&events)[0];
    assert!(u.recent.is_empty(), "{:?}", u.recent);
    assert_eq!(protocol::usage::sum_tokens(&u.conversation).output, 31);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn many_requests_at_once_send_the_latest_only() {
    let root = temp("cap");
    let now = clock::now_ms();
    let transcript = root.join("s4.jsonl");
    let lines: Vec<String> = (0..protocol::usage::MAX_RECENT as u64 + 50).map(|i| answer(&format!("m{i}"), "claude-opus-5-5", now - 30_000 + i, 1, i)).collect();
    append(&transcript, &lines);
    let mut ledger = Ledger::new(root.join("state"), now);
    let events = tick(&mut ledger, &[claude("tc_m", "c4", &transcript, None)], now);
    let recent = &usages(&events)[0].recent;
    assert_eq!(recent.len(), protocol::usage::MAX_RECENT);
    assert_eq!(recent.last().unwrap().tokens.output, protocol::usage::MAX_RECENT as u64 + 49, "the latest kept");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_new_conversation_in_the_pane_has_no_task_until_its_own_prompt() {
    let root = temp("task");
    let now = clock::now_ms();
    let (a, b) = (root.join("a.jsonl"), root.join("b.jsonl"));
    append(&a, &[answer("a1", "claude-opus-5-5", now - 5000, 1, 1)]);
    append(&b, &[answer("b1", "claude-opus-5-5", now - 1000, 1, 1)]);
    let mut ledger = Ledger::new(root.join("state"), now);
    let events = tick(&mut ledger, &[claude("tc_t", "ca", &a, Some(now - 6000))], now);
    assert!(usages(&events)[0].task.is_some());
    // `/clear`: another conversation, the pane's mark still the old prompt's.
    let events = tick(&mut ledger, &[claude("tc_t", "cb", &b, Some(now - 6000))], now);
    assert_eq!(usages(&events)[0].task, None);
    let events = tick(&mut ledger, &[claude("tc_t", "cb", &b, Some(now - 500))], now);
    assert_eq!(usages(&events)[0].task_since_ms, Some(now - 500), "its own prompt");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_request_copied_into_another_transcript_counts_once_today() {
    let root = temp("copied");
    let now = clock::now_ms();
    let (a, b) = (root.join("a.jsonl"), root.join("b.jsonl"));
    append(&a, &[answer("m1", "claude-opus-5-5", now - 5000, 10, 1)]);
    // A resumed conversation starts with the history of the first one.
    append(&b, &[answer("m1", "claude-opus-5-5", now - 5000, 10, 1), answer("m2", "claude-opus-5-5", now - 1000, 5, 1)]);
    let mut ledger = Ledger::new(root.join("state"), now);
    tick(&mut ledger, &[claude("tc_x", "ca", &a, None)], now);
    let events = tick(&mut ledger, &[claude("tc_x", "cb", &b, None)], now);
    let day = today(&events).unwrap();
    let input: u64 = day.iter().map(|d| protocol::usage::sum_tokens(&d.tokens).input).sum();
    assert_eq!(input, 15);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn past_midnight_yesterdays_requests_leave_today() {
    let root = temp("midnight");
    let now = clock::now_ms();
    let (_, midnight) = clock::local_day(now);
    let transcript = root.join("s5.jsonl");
    append(&transcript, &[answer("m1", "claude-opus-5-5", now - 1000, 7, 1)]);
    let mut ledger = Ledger::new(root.join("state"), now);
    let events = tick(&mut ledger, &[], now);
    assert!(today(&events).unwrap().is_empty());
    tick(&mut ledger, &[claude("tc_n", "cn", &transcript, None)], now);
    // A day later, the terminal closed: the conversation is done with, today is empty again.
    let later = midnight + 25 * 3_600_000;
    let events = tick(&mut ledger, &[], later);
    let (day, since_ms, sessions) =
        events.iter().find_map(|e| if let AgentEvent::UsageToday { day, since_ms, sessions } = e { Some((day.clone(), *since_ms, sessions.clone())) } else { None }).unwrap();
    assert_eq!((day, since_ms, sessions.len()), (clock::local_day(later).0, clock::local_day(later).1, 0), "the day and its midnight");
    assert!(ledger.conversations.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_line_split_across_reads_and_crlf_endings_count_once() {
    let root = temp("split");
    let now = clock::now_ms();
    let transcript = root.join("s6.jsonl");
    let first = answer("m1", "claude-opus-5-5", now - 2000, 3, 4);
    let (head, rest) = first.split_at(first.len() / 2);
    // Half a line, as a writer caught in the middle of it leaves it.
    fs::write(&transcript, head).unwrap();
    let mut ledger = Ledger::new(root.join("state"), now);
    let live = [claude("tc_s", "cs", &transcript, None)];
    let events = tick(&mut ledger, &live, now);
    assert!(usages(&events).iter().all(|u| u.conversation.is_empty()), "nothing read of half a line: {events:?}");
    // Its end, with Windows line endings, then another answer written the same way.
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new().append(true).open(&transcript).unwrap();
        write!(f, "{rest}\r\n{}\r\n", answer("m2", "claude-opus-5-5", now - 1000, 5, 6)).unwrap();
    }
    let events = tick(&mut ledger, &live, now + 10);
    let u = usages(&events)[0];
    let sum = protocol::usage::sum_tokens(&u.conversation);
    assert_eq!((sum.input, sum.output), (8, 10), "both answers, each once");
    assert_eq!(u.recent.len(), 2);
    let events = tick(&mut ledger, &live, now + 20);
    assert!(usages(&events).is_empty(), "nothing read twice: {events:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_claude_line_without_a_message_id_falls_back_to_its_request_id() {
    let line = r#"{"type":"assistant","requestId":"req_9","uuid":"u1","message":{"model":"claude-opus-5-5","usage":{"input_tokens":1,"output_tokens":2}},"timestamp":"2026-12-18T10:00:00Z"}"#;
    assert_eq!(claude::request_of(line.as_bytes()).unwrap().id, "req_9");
    let line = r#"{"type":"assistant","uuid":"u1","message":{"model":"claude-opus-5-5","usage":{"input_tokens":1,"output_tokens":2}},"timestamp":"2026-12-18T10:00:00Z"}"#;
    assert_eq!(claude::request_of(line.as_bytes()).unwrap().id, "u1");
    // No id at all, or no time: not counted (it could never be told apart from another line).
    let line = r#"{"type":"assistant","message":{"model":"claude-opus-5-5","usage":{"input_tokens":1}},"timestamp":"2026-12-18T10:00:00Z"}"#;
    assert_eq!(claude::request_of(line.as_bytes()), None);
    let line = r#"{"type":"assistant","message":{"model":"claude-opus-5-5","id":"m","usage":{"input_tokens":1}},"timestamp":"yesterday"}"#;
    assert_eq!(claude::request_of(line.as_bytes()), None);
    // Counts that are not whole numbers are read as none.
    let line = r#"{"type":"assistant","message":{"model":"claude-opus-5-5","id":"m","usage":{"input_tokens":-4,"output_tokens":"9","cache_read_input_tokens":1.5,"cache_creation_input_tokens":3}},"timestamp":"2026-12-18T10:00:00Z"}"#;
    assert_eq!(claude::request_of(line.as_bytes()).unwrap().tokens, Tokens { cache_write: 3, ..Tokens::default() });
}

#[test]
fn codex_payload_variants_are_read_or_refused_whole() {
    // No model: counted all the same, under "unknown".
    let line = codex::line_of(&json!({"session_id": "s", "token_usage": {"input_tokens": 4, "output_tokens": 1}}), 5, 6).unwrap();
    let r = codex::request_of(line.as_bytes()).unwrap();
    assert_eq!((r.model.as_str(), r.tokens), ("unknown", Tokens { input: 4, output: 1, ..Tokens::default() }));
    // The request's usage nested next to the session's.
    let nested = json!({"session_id": "s", "model": "gpt-5", "token_usage": {"total_token_usage": {"input_tokens": 900}, "last_token_usage": {"input_tokens": 10, "cached_input_tokens": 4, "output_tokens": 2}}});
    let r = codex::request_of(codex::line_of(&nested, 1, 1).unwrap().as_bytes()).unwrap();
    assert_eq!(r.tokens, Tokens { input: 6, output: 2, cache_read: 4, cache_write: 0 });
    // Only the session's total: not a request's, nothing counted.
    assert_eq!(codex::line_of(&json!({"session_id": "s", "token_usage": {"total_token_usage": {"input_tokens": 900}}}), 1, 1), None);
    // More cached than input (a rounding of the agent): no input underflows.
    let r = codex::tokens_of(&json!({"input_tokens": 3, "cached_input_tokens": 5})).unwrap();
    assert_eq!(r, Tokens { input: 0, cache_read: 5, ..Tokens::default() });
    // A session id with a control character, or far too long, names no conversation.
    assert_eq!(codex::line_of(&json!({"session_id": "a\nb", "token_usage": {"input_tokens": 1}}), 1, 1), None);
    assert_eq!(codex::line_of(&json!({"session_id": "x".repeat(600), "token_usage": {"input_tokens": 1}}), 1, 1), None);
    // A model name with a control character is replaced, never written.
    let line = codex::line_of(&json!({"session_id": "s", "model": "gpt\u{1b}[31m", "token_usage": {"input_tokens": 1}}), 1, 1).unwrap();
    assert_eq!(codex::request_of(line.as_bytes()).unwrap().model, "unknown");
    // A line of the file whose tokens do not read is skipped.
    assert_eq!(codex::request_of(br#"{"id":"1","at_ms":1,"session":"s","model":"m","tokens":"many"}"#), None);
}

#[test]
fn a_codex_subagent_gets_its_type_from_a_later_request() {
    let root = temp("codex-type");
    let state = root.join("state");
    let now = clock::now_ms();
    let file = codex::pane_file(&state, "%4").unwrap();
    let request = |agent_type: Option<&str>, pid: u32| {
        let mut p = json!({"session_id": "x2", "model": "gpt-5-codex", "agent_id": "w1", "token_usage": {"input_tokens": 10}});
        if let Some(t) = agent_type {
            p["agent_type"] = json!(t);
        }
        codex::line_of(&p, now - 1000, pid).unwrap()
    };
    codex::append(&file, &request(None, 1), codex::MAX_FILE_BYTES).unwrap();
    let mut ledger = Ledger::new(state.clone(), now);
    let live = [Live { session: "tc_w".into(), source: Some(UsageSource::Codex), agent_session: Some("x2".into()), ..Live::default() }];
    let events = tick(&mut ledger, &live, now);
    assert_eq!(usages(&events)[0].subagents[0].agent_type, None);
    codex::append(&file, &request(Some("worker"), 2), codex::MAX_FILE_BYTES).unwrap();
    let events = tick(&mut ledger, &live, now + 10);
    let u = usages(&events)[0];
    assert_eq!((u.subagents.len(), u.subagents[0].agent_type.as_deref()), (1, Some("worker")));
    assert_eq!(protocol::usage::sum_tokens(&u.subagents[0].total).input, 20);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_seen_list_that_does_not_read_is_skipped_line_by_line() {
    let root = temp("seen");
    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    let now = clock::now_ms();
    let transcript = root.join("s7.jsonl");
    append(&transcript, &[answer("m1", "claude-opus-5-5", now - 1000, 9, 1)]);
    let (day, _) = clock::local_day(now);
    let good = json!({"source": "claude_code", "agent_session": "c7", "session": "tc_l", "transcript": transcript.to_string_lossy()});
    let lines = [
        "not json".to_string(),
        json!({"source": "gemini", "agent_session": "g", "session": "tc_g"}).to_string(),
        json!({"source": "claude_code", "agent_session": "", "session": "tc_e", "transcript": transcript.to_string_lossy()}).to_string(),
        json!({"source": "claude_code", "agent_session": "c8", "session": "tc_d", "transcript": "/dev/zero"}).to_string(),
        json!({"source": "claude_code", "agent_session": "c9", "session": "tc_r", "transcript": "relative.jsonl"}).to_string(),
        good.to_string(),
    ];
    fs::write(state.join(format!("seen-{day}.jsonl")), lines.join("\n")).unwrap();
    let mut ledger = Ledger::new(state, now);
    let events = tick(&mut ledger, &[], now);
    let day = today(&events).unwrap();
    assert_eq!(day.len(), 1, "{day:?}");
    assert_eq!((day[0].session.as_str(), protocol::usage::sum_tokens(&day[0].tokens).input), ("tc_l", 9));
    let _ = fs::remove_dir_all(&root);
}
