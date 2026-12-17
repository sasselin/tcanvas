//! Which command lines run a coding agent: the agent (statuses) and the app (its project list) agree
//! on them.

/// Coding agent CLIs, by program name.
const CODING_AGENTS: [&str; 10] = ["claude", "codex", "gemini", "agy", "opencode", "aider", "copilot", "cursor-agent", "qwen", "droid"];

/// Whether `cmdline` runs a coding agent: the program, or the script a runtime runs
/// (`node .../codex.js`, `python -m aider`...).
pub fn is_coding_agent(cmdline: &str) -> bool {
    cmdline.split_whitespace().take(3).any(|arg| {
        let name = arg.rsplit('/').next().unwrap_or(arg);
        let name = name.split_once('.').map_or(name, |(stem, _)| stem);
        CODING_AGENTS.contains(&name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coding_agents_are_recognized() {
        for c in ["claude", "/home/me/.local/bin/claude --resume", "node /usr/lib/node_modules/@openai/codex/bin/codex.js", "gemini", "cursor-agent", "python3 -m aider"] {
            assert!(is_coding_agent(c), "{c}");
        }
        for c in ["vim notes.md", "sleep 4", "node server.js", "claude-squad"] {
            assert!(!is_coding_agent(c), "{c}");
        }
    }
}
