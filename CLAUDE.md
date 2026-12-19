# CLAUDE.md

Guide for Claude sessions working on **tcanvas**, an open-source native Windows app (also built
as a native Linux app) that shows WSL terminals as tiles sharing the window, project by project (egui/eframe +
wgpu, `alacritty_terminal` for emulation). Every card is a tmux session inside WSL; a Linux companion binary,
`tcanvas-agent`, watches those sessions and talks to the app over stdin/stdout.

## Working with the maintainer

- The maintainer writes in French: **answer them in French**, but write **everything that
  lands in the repo in English** (see "Language rule").
- Commit or push **only when asked**. Commit messages are **Conventional Commits** (CHANGELOG
  and versions are generated from them): `<type>: <Capitalized English subject>`, type in
  `feat fix perf refactor docs test style build ci chore revert` (optional scope:
  `fix(agent): ...`, breaking: `feat!:`), blank line, then `- ` bullets describing the change per
  area. `scripts/git-hooks/commit-msg` checks it (`git config core.hooksPath scripts/git-hooks`).
  Older pushed commits (some in French, no type) stay as they are; never rewrite history.
- "Done" means tested and working on both Linux and Windows (see "Verification").

## Workspace layout

Cargo workspace (`Cargo.toml`, edition 2024, resolver 3):

- `crates/protocol` - shared message types (`AgentCmd`, `AgentEvent`, `TermStatus`,
  `Problem`, ...), JSON lines via `encode`/`decode`. Also owns the tmux socket name and the
  session prefix (`SESSION_PREFIX = "tc_"`). Command families beyond sessions and changes:
  worktrees (`PlanWorktree`, `CreateWorktree`, `RefreshWorktrees`, `Cleanup`, `WorktreeSizes`),
  tasks (`WatchTasks`, `EditTasks`, `AdoptTasks`, `SetTaskHooks`), `SendText`, review/merge
  (`Review`, `ReviewFiles`, `ReviewDiff`, `Merge`), and the activity (`WatchActivity` ->
  `AgentEvent::Activity`, typed `ActivityEvent`s in `activity.rs`; `Hello::activity`), and the
  dispatcher (`dispatch.rs`: `SetProjects`, `StartTaskRequest`/`StartTaskAnswer` with a typed
  `StartRefusal` that says what the person must settle (`NoTaskCommand`, `NotAGitRepo`,
  `BranchExists`, `NeedsPerson`, `NotDispatcher`...; `Unknown` for a newer peer's),
  `EnsureDispatcherFolder`/`DispatcherFolderReady`; `Hello::dispatch`; the time limits of a start,
  `START_OPEN_LIMIT_SECS` (app) below `START_ANSWER_LIMIT_SECS` (agent)). `task_command.rs` validates and expands the
  `{task}` placeholders of a task command (a whitelist, see "Git, home and data safety").
  `usage.rs`: token usage (`AgentEvent::Usage` per session, `UsageToday`; typed numbers, the app
  prices them).
- `crates/agent` - binary `tcanvas-agent` (runs in WSL). Subcommands:
  `serve` (default), `install-hooks [--tasks]`, `uninstall-hooks [--tasks]`, `hook <event>`,
  `hooks [bash|zsh]`, `kill <session>`, `task <list|show|add|note|status|dep|start|prime>
  [--project <p>]`, `projects [--json]`, `install-dispatcher <folder>`. Code in
  `src/features/*.rs`: serve loop, tmux access, status from tmux + /proc, `timing` (last command
  from the shell hooks' marks), shell hooks (`hooks`), coding agent hooks (`agent_hooks`), git
  changes, session kill, `activity` (the per-pane activity journal the hook writes, tailed by
  `serve` while the app watches), `send` (text pasted through tmux), `worktrees` (lists), `create` (new
  worktree), `recipe` (`.tcanvas.toml`), `cleanup`, `review`, `merge`, `tasks` (the task store,
  `~/.local/share/tcanvas/tasks/`, flock + atomic writes), `task_cli` (`tcanvas-agent task`) and
  `task_skill` (the `tcanvas-tasks` skill, `task_skill.md`), `usage/` (tokens of the coding agents,
  on its own thread: Claude Code transcripts and their subagents' read as they grow (`tail.rs`),
  Codex's `PostModelRequest` hook file per pane (`codex.rs`), the day's list of conversations seen
  that lets "today" survive a restart; all under `~/.local/state/tcanvas/usage/`), and `dispatch/`
  (the dispatcher: `mod.rs` the projects file `~/.local/share/tcanvas/projects.json`, written on
  `SetProjects` (folders `~/...` expanded with the home), and `--project` resolution (`Naming`:
  `list`/`show`/`prime` take a unique start of a name, what writes needs an id, a whole name or a
  folder); `spool.rs` the start requests in `~/.local/share/tcanvas/requests/` (0700;
  `<id>.request`/`<id>.answer`, 0600, atomic, never read through a link; `serve` holds
  `.serve.lock` while it answers, so `task start` knows when no app is there; refusals in words
  saying what the person must do; exit 3 = still starting; `--json` always one object);
  `watch.rs` `serve`'s thread checking each request (project, task startable and never linked to
  a session, one pending per task, limits: 6 starts an hour and 3 running, a start running while
  its tmux session exists or its status is inbox/todo/active, recorded in `requests/.starts.json`;
  an unreadable record = an hour full, written again; a late `Started` still recorded) before
  `StartTaskRequest`; `folder.rs` and `skill.md` the `tcanvas-dispatch` skill, `CLAUDE.md` and
  `.claude/settings.json` (allowing `tcanvas-agent projects`/`task` only; kept when there) of the
  dispatcher's folder, never written into the home itself). `task add --title-stdin` reads the
  title (and with `--description-stdin`, the description after its first line) from stdin.
- Coding agents (Claude Code, Codex, Gemini CLI, Copilot CLI, Qwen Code) report `working`,
  `ready` (turn over, a message is expected), `asking` (a permission, a choice, anything
  unknown) or `background` (turn over, but a subagent, monitor, workflow or teammate it started
  is still active: `background_tasks` of the turn end, shells and entries surely finished or idle
  left out; an entry whose status is not known makes the turn end `asking`; a question pending
  in a subagent (`@tc_agent_question`, per agent id, until that agent's next tool or a prompt the
  user submits) makes it `asking` too; `agent_hooks::state_of`) through their own hooks: `install-hooks` merges
  `tcanvas-agent hook <event>` into
  their settings, the hook sets the pane option `@tc_agent` (state + its ancestor pids), and
  the status loop trusts it only while one of those pids is in the foreground. Both `ready` and
  `asking` are `TermStatus::WaitingInput`; `SessionInfo::waiting_for` tells them apart;
  `background` is `Running` with `SessionInfo::background`, and is never typed to. App side,
  a `ready` wait is settled once, during that wait and in a focused window, its terminal gets the
  keyboard (a click, `GoToCard`, Ctrl+Shift+J, a row) or the user types or clicks in it
  (`World::engage`, `Card::wait_seen`, per `agent_turn_mark`, memory only); merely keeping the
  keyboard from before the wait is no look, nor is typing in a palette or a popup over it.
  `Card::status()` then says `Idle`, its word "agent ready" (`Card::status_word`, also on its rail
  row); `asking` is never settled that way. A turn over with background work running is shown "in
  background", and drops the alert of the wait before it (`Card::set_info`). Codex's `PostModelRequest` hook never touches the mark: it only appends the
  request's tokens to its pane's file (`usage::codex`, capped, a failure ignored). An Enter
  on a permission prompt usually means "Yes": when in doubt the mark is `asking`, and
  `SendText { only_if_ready }` checks it again before the paste and before the Enter, and refuses
  several lines where they could be several Enters (`send.rs`, `takes_lines`: depends on the tmux
  version; copy mode is left first, it hides the answer). Without
  hooks, a known agent CLI quiet for 5 s counts as waiting (for what is unknown). The same hook keeps the last prompt
  and moves prompt/turn marks (with the checked-out commit) that a started task's status follows
  (`tasks/start.rs`, `Follow`). The hook also appends prompts, tool calls (name and a short target)
  and subagent starts and stops (`SubagentStart`/`SubagentStop`, installed for Claude Code and
  Codex, which never move the mark) to the pane's activity journal
  (`~/.local/state/tcanvas/activity/<socket>-<server pid>-<server start>/<pane>.jsonl`, capped
  and rewritten atomically, secrets in targets masked, `ActivityEvent::sanitize` on write and on
  read): a separate channel whose failures never touch the mark nor the hook's answer. An install
  lacking only those events is sent as `Hooks::Missing` with `hooks_outdated` (an older app still
  reads it), and the app offers an update rather than an install.
  `install-hooks --tasks` is the separate, opt-in task integration
  (session start hook running `task prime`, plus the skill for Claude Code and Codex).
- `crates/app` - package `tcanvas` (lib + Windows exe). `src/lib.rs` declares the modules;
  `build.rs` (Windows target only) embeds `assets/icon.ico` (needs mingw-w64 `windres`) and
  builds `tcanvas-agent` for `x86_64-unknown-linux-musl` (static, any distro) in its own target
  dir under `OUT_DIR`. `agent_link/install.rs` embeds it and, on startup, copies it to
  `~/.local/bin/tcanvas-agent` in WSL when `~/.local/share/tcanvas/agent.id` holds another
  build hash: the exe alone is the whole distribution. `TCANVAS_AGENT` skips this.
- `scripts/` - `deploy.sh`, `watch.sh`, `test-windows.sh`, `screenshots.sh`, `git-hooks/`.
- `installer/` - `tcanvas.nsi` (Windows installer, NSIS, built on Linux with `makensis`) and
  `install.sh` (Linux archive installer, into `~/.local`).
- `.github/workflows/` - `ci.yml` (tests, clippy, fmt, Windows cross-build, PR title check) and
  `release.yml` (release-plz, then builds attached to the GitHub release; see "Releases").
- `docs/screenshots/` - README images, generated (see "Screenshots").
- `assets/` - icons (SVG/PNG/ICO).

## App architecture: vertical slices

- `crates/app/src/features/<name>/` - one folder per feature (`tiles` (the split tree of a project's
  terminals, pure, `tree.rs`; where each tile goes; `view.rs`: the lines between tiles), terminal_card
  (draws each terminal in its tile, its tabs and the drags between tiles), wires, projects, changes, filters, jump, notifications,
  persistence, agent_link, updates, shortcuts, `settings` (the Settings window, `World::settings`),
  `spaces` (one open project; `rail.rs`: the rail that lists them all), `worktrees` (branch
  menu, create dialog, cleanup window, recipe trust), `tasks` (list, editor, task start), `queue`
  ("Your turn", drawn in the rail; `reply.rs`: answering a coding agent from its row), `activity` (every coding agent of
  every project as a live graph, in the room of the tiles: `graph.rs` its nodes from the `World` and `ActivityInput`,
  `intake.rs` the agent's `Activity` messages made into inputs (each event once, today's only),
  `layout.rs` the force layout, `stats.rs` the figures and the active projects, `view.rs` the painting), `drawer` (the panel under the tiles, with the tabs Changes and
  Tasks; `status_bar.rs`: the bar under it), ...). Review and merge live in `changes` (`review.rs`, `merge.rs`), next
  to what they share with the working changes: `diff.rs` (git's text to files and numbered lines, pure),
  `rows.rs` (those lines on screen), `list.rs` (files and commits); command
  templates and quick messages in `projects`. `dispatch` (#117): the projects told to the agent
  (`AgentCmd::SetProjects`, on a `Hello` with `dispatch`, then once changes settle), the starts
  agents ask for (`AgentEvent::StartTaskRequest`, refused when Settings > General "Let agents start
  tasks" is off (its default), when `requested_by` is not the tmux session of a card of the
  dispatcher's project (`Settings::dispatcher`, an id, never a folder's name: `NotDispatcher`), the
  project is unknown or 12 were accepted or are under way in the hour) and "New dispatcher" (its
  project on `~/tcanvas-dispatcher`, prepared by the agent (`EnsureDispatcherFolder`); the project
  and its `claude` terminal open only on `DispatcherFolderReady { ok: true }`, and `SetSettings`
  remembers it and turns the setting on).
  A slice owns its state, UI, logic and its unit tests.
- `usage` prices what the agent reports (`settings::prices`, the table of Settings > Costs) into
  `World::card_usage` (read by `terminal_card`: the title bar's chip) and `World::project_usage`
  (drawn by `usage` in the header). Costs are an API-equivalent estimate, never called a bill.
- `crates/app/src/shell/` - shared plumbing only: `App`/`Config` (`mod.rs`, global
  shortcuts), `world.rs` (shared data read by every slice), `event.rs` (event bus: the
  only way a slice acts on another), `i18n.rs`, `theme.rs`, `fonts.rs`, `widgets.rs`,
  `launch.rs` (spawning `tcanvas-agent` through `wsl.exe`).
- New feature -> new slice folder + `pub mod` line in `lib.rs`. Do not grow `shell/` with
  feature logic.
- Keep logic **pure and testable outside egui** (e.g. `terminal_card/input.rs` maps keys to
  bytes with no UI); the egui code just wires inputs to those functions.
- The agent sends **typed values, not human text**: errors are `protocol::Problem` variants
  and the app translates them (`Texts::problem`). Never put UI sentences in the protocol.
- Slices only talk through `Event`s and `World`, never by calling each other. The main links of
  the newer slices:
  - `NewWorktree` (projects menus -> worktrees dialog); `RemoveWorktree` (merge follow-up ->
    cleanup window, with its own checks).
  - `ReviewWorktree` (branch menu, tasks, queue -> changes in review mode).
  - `PlanTaskWorktree`/`TaskWorktreePlanned`, `CreateTaskWorktree`/`TaskWorktreeCreated`/
    `TaskWorktreeFailed` (tasks <-> worktrees to start a task), then `NewTaskCard`
    (-> terminal_card).
  - `SetTaskStatus` (merge "move to done" -> tasks); `ShowTask` (queue, jump, spaces -> tasks).
  - `StartTaskByAgent`/`AgentStartAnswered` (dispatch <-> tasks, `tasks/by_agent.rs`): the same
    start as the tab's, without a dialog (what would ask the user refuses, typed), answered
    `Started` once the card really exists (`NewTaskCard` seen, `World::card` there), `Failed` with
    its reason in words (`why`, shown in a toast by dispatch). Never the main checkout; turning
    the setting off refuses the starts not launched yet. `NewDispatcher` (settings -> dispatch).
  - A start **not by hand** (`TaskCard::by_agent`): `terminal_card` places the card by the setting
    and moves nothing else (`create_behind`): the tabs shown stay in front, full screen, the open
    project, the keyboard and the activity view stay as they were; in Grid, the open project's
    grid is not rebuilt: the card becomes a tab behind the focused tile.
  - `ShowChanges`, `ShowTask`, `ToggleChanges`, `ToggleTasks` (anyone -> drawer, the only slice that
    sets `World::changes_open` and `tasks_open`: at most one).
  - `BorrowKeyboard`/`ReturnKeyboard` (a field outside any window, the drawer -> terminal_card).
  - `SendText`/`TextSendOutcome`: the only way to type into a terminal (quick messages, replies;
    the outcome's `only_if_ready` says which of the two it answers).
  - `World`: `card_worktrees` and `git_groups` (by worktrees), `card_tasks` and `task_lists` (by
    tasks), `queue`, `replying_to` and `reply_typing` (by queue, read by jump, terminal_card and
    notifications), `review_unsupported` and
    `reviewed_worktrees` (by changes, read by the branch menu), `settings` (by settings, read by
    `World`'s tile placement), `room` and `cell` (measured each frame by the shell and terminal_card).
  - `World`: `card_usage` and `project_usage` (by usage, read by terminal_card and the header).
  - `ToggleActivity` (rail, Ctrl+Shift+A, the view's header -> activity, the only slice that sets
    `World::activity_open`); going to a terminal, a project or a panel of the tiles closes the view.
  - `GoToCard` (queue, jump, rail, notifications, tasks, worktrees, a new terminal: opens its project,
    shows its tab, gives it the keyboard), `ShowCard` (the same without the keyboard: a reply, a
    filter).

## Look

- **Colors mean one thing each** and live in `shell/theme.rs`: amber (`WAITING`) says "waiting for
  you" and nothing else, blue (`FOCUS`) is focus and accent, green (`RUNNING`) running or done, red
  (`FAILED`) failed, errors and deletions; cautions use `WARNING`, a lighter red. Slices define no
  color of their own (ANSI colors of terminals excepted); tests check the contrast and the amber.
- A status never shows by color alone: `widgets::status_mark` (disc, ring, square), with a word or
  an accessibility name.
- Fonts (`shell/fonts.rs`): Hanken Grotesk for the interface, its SemiBold through
  `fonts::strong()` (egui's `strong()` only changes the color). Terminals and diffs keep Hack:
  another font would resize every terminal.
- Icons are drawn (`shell/icons.rs`, `widgets::icon_button`), never typed as symbols in a text.
  The accessibility name of a button is made of words and unique on screen: tests look it up.

## i18n

- All UI text lives in the `Texts` struct in `crates/app/src/shell/i18n.rs`, with two
  tables: `EN` and `FR`. Adding a field forces both tables to be filled (it will not
  compile otherwise). Never hard-code UI strings in slices; use `t().<field>`.
- Language (`i18n::resolve`): `TCANVAS_LANG=fr|en` overrides; then the one chosen in Settings >
  General (`Settings::language`, applied at once by `i18n::choose` and on load); otherwise the OS
  display language via `sys-locale` (Windows user language, `LANG` on Linux). Any `fr*` locale
  gives French, everything else falls back to English. Stored per thread so each test can pick
  one: a saved "system" choice never overrides it. Each language names itself
  (`Texts::language_name`), whatever the UI shows.
- Tests: `crates/app/tests/ui.rs` builds its harness with `Lang::Fr` by default and has at
  least one test using `Lang::En` (`harness_in`); inline slice tests call
  `i18n::set(Lang::Fr)` before asserting on texts. Keep that pattern: assert on FR strings,
  plus at least one English check for any new screen.

## Language rule (enforced)

Everything in the repo is English: code, identifiers, comments, doc comments, README,
tests, scripts, SVG comments, commit messages. **Sole exceptions:** the `pub const FR: Texts`
table in `shell/i18n.rs`, and string literals in test code asserting those French strings.
`crates/app/tests/english_only.rs` scans the root docs and TOML files and every
`.rs/.sh/.svg/.toml/.md/.yml/.nsi/.desktop` under `crates/`, `scripts/`, `assets/`, `installer/`,
`.github/`; it fails on accented letters
or common French words (its word list includes short words, so check comments and examples).

## Tests

Every slice ships with automated tests; a feature is not finished without them.

- **Unit tests**: inline `#[cfg(test)] mod tests` next to the pure logic (input mapping,
  tile tree, layout, persistence, protocol round trips, agent parsing, ...).
- **Agent integration tests** (`crates/agent/tests/live_*.rs`: tmux, changes, agent hooks,
  activity, send, worktrees, create, recipe, cleanup, review, merge, tasks, task CLI, dispatch and its edges): a real tmux server
  on a throwaway socket via `TCANVAS_TMUX_SOCKET`, throwaway git repositories with
  `GIT_CONFIG_GLOBAL=/dev/null` and `GIT_CONFIG_NOSYSTEM=1`, and a scratch `HOME` (plus
  `TCANVAS_TEST_HOME`) wherever something writes to the home.
- **Headless UI tests** (`crates/app/tests/ui.rs`): `egui_kittest` harness around the real
  `App`, with launcher and agent disabled through `Config` and a temp config dir.
- **End to end** (`crates/app/tests/e2e_*.rs`: `tmux`, `command`, `send_text`, `recipe`,
  `task_start`, `reply`, `activity`, `dispatch`): real PTY + real tmux (throwaway socket) + real `tcanvas-agent`. On Linux they
  build the agent themselves; on Windows they need `TCANVAS_E2E_AGENT` (set by
  `scripts/test-windows.sh`) and are skipped without it.
- `crates/app/tests/english_only.rs`: the language rule above.
- Test-only environment variables (all read by the agent unless noted):
  - `TCANVAS_TEST_HOME`: replaces the home for the task store, the merge's private worktrees,
    the activity journals (written by `hook` inside the test's tmux server: start that server
    with it), and (app side, forwarded through `wsl.exe`) the `HOME` of everything a card runs. Hook
    installation follows `HOME` itself: tests set both.
  - `TCANVAS_E2E_AGENT`: the Linux agent the Windows e2e tests use.
  - `TCANVAS_RECIPE_TEST_DELAY_MS`: slows the recipe copies down (nothing must wait for them).
  - `TCANVAS_RECIPE_MAX_BYTES`, `TCANVAS_RECIPE_MAX_ENTRIES`, `TCANVAS_RECIPE_SEARCH_LIMIT`:
    lower the recipe limits.
  - `TCANVAS_MERGE_TEST_PAUSE` (a folder), `TCANVAS_MERGE_TEST_PAUSE_SPAWN`: stop a merge at
    named points until the test lets it go on.
  - `TCANVAS_MERGE_CEILING_SECS`, `TCANVAS_WRITE_LIMIT_SECS`: time limits of the merge's and the
    cleanup's git commands.
  - `TCANVAS_SCREENSHOTS_DIR`, `TCANVAS_DEMO_FRAMES`, `TCANVAS_ACTIVITY_FRAMES` (screenshot scenes):
    output folders.
  - `TCANVAS_TIMING` (app UI tests): also checks the frame time of the busy activity view, which
    is only printed otherwise (a loaded machine makes any limit flaky).

## Verification (before saying "done")

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --check
cargo build --release --target x86_64-pc-windows-gnu -p tcanvas   # Windows cross-build
./scripts/test-windows.sh   # suite compiled for Windows: real ConPTY + wsl.exe
./scripts/screenshots.sh    # only if the UI looks different: regenerate the README images
```

- Windows builds need `rustup target add x86_64-pc-windows-gnu x86_64-unknown-linux-musl` and
  `mingw-w64`; `test-windows.sh` extra args go to `cargo test`.
- An end to end test that times out is a bug to find, not a test to rerun: keep its output (the
  screens it prints) and look for what differs between runs. Terminals in tests never run the
  user's real rc files (scratch home through `TCANVAS_TEST_HOME`): a shell's startup can ask
  something and take the keys a test types (oh-my-zsh's update prompt did, in `e2e_tmux`).
- Formatting: `rustfmt.toml` keeps the long-line style (`max_width = 200`); run `cargo fmt`
  before committing, CI fails on `cargo fmt --check`.

## Three checks on every task

Every task the maintainer gives (feature, fix, refactor) gets these, without being asked: once the
change is committed and before its pull request is called done, three independent agents run in
parallel (model `opus`). Each gets the commit or the branch and this file, never the
implementer's conclusions, and reports concrete findings (file:line, scenario, fix):

1. **Security and data safety**: the rules of "tmux safety" and "Git, home and data safety",
   untrusted input (`layout.json` and other saved files, the agent's messages, task, command and
   recipe text), what can panic or lose data at startup, and tests touching the real home, the
   real tmux sockets or the repository being worked on.
2. **Code review**: correctness, the rules of this file (slices and events, i18n, colors, the
   language rule, UX decisions), docs that the change makes wrong (README, the shortcuts window,
   this file), weak or missing tests.
3. **Tester**: runs the whole "Verification" below (Linux, Windows, screenshots when the look
   changed), then tries what the tests miss (edge cases, the other language, a narrow window, an
   older saved file) and adds the tests that were missing. It works in its own worktree
   (`isolation: "worktree"`), never in a tree where tests already run.

Then fix every finding that holds up, rerun what the fixes touch, and list the findings in the
pull request with what was done about each (fixed, or why not).

## Releases

- Never bump versions, tag or edit `CHANGELOG.md` by hand. release-plz (`release-plz.toml`) keeps
  a `chore: Release vX.Y.Z` PR up to date on every push to `main`; merging it tags `vX.Y.Z`
  and creates the GitHub release, then `release.yml` attaches `tcanvas.exe`,
  `tcanvas-vX.Y.Z-setup-x64.exe`, `tcanvas-vX.Y.Z-linux-x86_64.tar.gz`, `SHA256SUMS` and build
  attestations, and updates winget (`sasselin.tcanvas`) when `vars.WINGET_ENABLED` is set.
- The whole workspace shares one version (`version.workspace`), released as `tcanvas`.
- The app updates itself from these releases (`features/updates`): it looks for `tcanvas.exe`,
  `tcanvas-vX.Y.Z-linux-x86_64.tar.gz` and `SHA256SUMS`, shows the release body (the CHANGELOG
  section) before updating and the embedded `CHANGELOG.md` after. Renaming those assets or
  changing the archive layout breaks updates for every installed copy.
- Native Linux: same app, `cfg(not(windows))` paths run tmux and the agent directly (agent next
  to the exe or in the `PATH`), notifications through D-Bus (`notify-rust`). Texts that mention
  WSL have a Linux variant (`Texts::agent_missing_help`, `Texts::folder_path_hint`).

## Screenshots

- The README images (`docs/screenshots/*.png`) are **generated**, never hand-made:
  `crates/app/tests/screenshots.rs` renders the real `App` headless with wgpu, with canned
  terminal output (`TerminalCards::show_canned`, no PTY) and agent events dispatched by hand.
  The scenes are `#[ignore]`d tests; `./scripts/screenshots.sh` runs them.
- **Keep them current**: any change that alters what the UI looks like (layout, colors, texts,
  new panel...) reruns `./scripts/screenshots.sh`; look at the PNGs, then commit them with the
  change. A notable new screen gets its own scene and a README image.
- `demo.gif` (top of the README) comes from the `demo` scene: it writes frames to
  `target/demo-frames/` and `screenshots.sh` assembles them with `ffmpeg` (12 fps, own palette).
  Keep it short and light (a few hundred KB).
- Scenes use the English UI and fake but realistic content (`/home/me/...`, no real data).
  Agent answers a scene needs (worktree lists, plans, reviews) are dispatched by hand after
  reading the command the app sent (`agent_sent()`). Some images are kept current without being
  in the README (`new-worktree.png`, `cleanup.png`).
- The `activity` scene (`activity.png`) shows the activity view with several projects' agents, their
  subagents, files glowing, a failed command, a wait, the day's tokens and cost and one agent's details;
  what moves is fed by hand (`Activity::feed`, token counts as `AgentEvent::Usage`/`UsageToday`) just
  before the picture, since the view's clock is the wall clock. `activity_live` draws the README's
  `activity.webp` on a clock set by hand (`Activity::set_clock`, a twelfth of a second per frame,
  however slow lavapipe is), assembled by `screenshots.sh` as a lossy animated WebP: as a GIF, its
  glows and moving lines weigh megabytes. Keep it a few hundred KB.
- The `mockup` scene renders the content of the interface's mockups (issue #79) at their size, one
  pixel per point, into `mockup-*.png` (ignored by git): compare them with the mockups side by side.
- The WSL GPU driver crashes in headless rendering: the script uses Mesa's lavapipe
  (`VK_ICD_FILENAMES`, needs `mesa-vulkan-drivers`).
- The harness loads Windows' Segoe UI Symbol from `/mnt/c/Windows/Fonts` (the app's fallback on
  Windows): Linux fonts lack glyphs Claude Code draws (`⎿`, `⏵`), and a missing glyph fails the
  render.

## Deploy and dev loop

- `./scripts/deploy.sh` - builds first (a failed build leaves the running app untouched),
  copies `tcanvas.exe` (which updates the agent in WSL on startup) to
  `%USERPROFILE%\tcanvas`, stops and restarts the app. tmux terminals survive the restart.
  `--no-start` skips relaunching.
- `./scripts/watch.sh` - dev mode: redeploys on every source change under `crates/`,
  `scripts/`, `Cargo.*`.

## tmux safety

- The maintainer runs a personal tmux on the **`default` socket: never touch it** (no bare
  `tmux` commands, no `kill-server`, no listing/killing its sessions).
- tcanvas uses its own socket: `protocol::TMUX_SOCKET = "tcanvas"` (`tmux -L tcanvas`),
  overridable with `TCANVAS_TMUX_SOCKET`. Always go through `protocol::tmux_socket()`.
- Tests must use a throwaway socket (e.g. `tcanvas-e2e-<pid>`) via `TCANVAS_TMUX_SOCKET`
  and clean it up; never run tests against `tcanvas` or `default`.
- Windows env vars do not cross `wsl.exe`: `shell/launch.rs` forwards the socket explicitly.
- CI runs a newer tmux and git than a typical dev machine: end-to-end tests wait on reliable
  signals (an agent event, a file, a pane's content) with a deadline, never on fixed sleeps nor
  on the behavior of one tmux version.

## Git, home and data safety

- Tests (and experiments) that create, remove or merge worktrees and branches run only on
  throwaway repositories, never on the repository being worked on, and never with the real home:
  scratch `HOME` and `TCANVAS_TEST_HOME`, git without the user's configuration.
- Never install or uninstall hooks (`install-hooks`, `--tasks`, `uninstall-hooks`) against the
  real home from tests or experiments: they edit `~/.bashrc` and every coding agent's settings.
- The merge never writes in the user's worktrees except its final `git merge --ff-only` in the
  base's worktree; it is prepared in the agent's private worktree, and the branch's worktree is
  never written. Nothing is undone there automatically: a failed fast-forward is reported, with
  the commands to finish or go back. Nothing is ever pushed or fetched.
- Cleanup deletes only after the user's confirmation, and never forces git (`--force`, `-D`).
- A start asked from the command line (`task start`) is a trust boundary: the agent checks it and
  its limits before the app sees it, and the app decides: off by default (`Disabled`), only from a
  terminal of the dispatcher's project (`NotDispatcher`), its own hourly limit. A started task runs
  the project's task command with that command's permissions on text the dispatcher gathered: the
  setting's help says so. The dispatcher's skill, `CLAUDE.md` and `.claude/settings.json` go only
  into its own folder (`install-dispatcher`; `EnsureDispatcherFolder` only under the home, never the
  home itself, never through a link; existing files kept). The skill passes titles and
  descriptions on stdin, never in a command line.
- Task text and command text are data: never spliced into a command line. A task reaches its
  command only as exported variables (`TCANVAS_TASK`, `TCANVAS_TASK_REF`, `TCANVAS_TASK_TITLE`,
  `TCANVAS_TASK_FILE`), and a template names them only through placeholders that are whole
  words outside quotes (`protocol::task_command`, a whitelist that refuses anything else). Text
  sent to a session goes through a tmux buffer (`send.rs`), never through `send-keys` arguments.

## UX decisions to preserve

- **Ctrl+C always sends ^C** to the terminal, never copy (egui's `Event::Copy` becomes
  `0x03`). Plain Ctrl+V pastes through egui's `Event::Paste` (bracketed when enabled).
- Copy/paste: **Ctrl+Shift+C** (selection is already copied by tmux on mouse release; must
  not send ^C) and **Ctrl+Shift+V** / **right-click** to paste (`terminal_card/input.rs`
  `clip_action`, `terminal_card/clipboard.rs` via `arboard`).
- **Alt+right-click** goes to tmux (its menu); Alt+click and Shift+click go to the terminal.
- One project is always open; no view shows several. **Deliberate exception**: the activity view
  (`activity`) is an overview of every project, not a workspace: it shows no terminal and types nowhere
  (opening it borrows the keyboard, closing it gives it back; going to a terminal, a project or a panel
  closes it). It takes the room of the tiles and the drawer, its figures replace the status bar's (the
  problems and the gear stay); the terminals keep running behind it, none drawn nor resized. Its
  colors keep their meaning (amber only for a wait from `Card::status`/`wait_seen`/`in_background`,
  never decided by the view), an agent's kind is a shape. It draws at full rate (`request_repaint`)
  only while open, visible, focused, "Animate the activity view" is on and something travels (a spark,
  a layout settling); about 30 frames a second while glows only breathe (an agent at work or waiting)
  or fade; otherwise one frame a second (`repaint_delay`). It asks the agent for the activity
  (`WatchActivity { on: true }`) only while open, again when the agent says hello, and `on: false` when
  it closes. Each event is old or live by its own time, whatever message it comes in: one stamped
  before the last ask (`watched_ms`, minus `LIVE_SLACK_MS`) only builds the graph at its own time
  (negative before the view's clock started: never "now"), one after moves. A card told an agent by
  its hooks stays one only while the foreground command it was told under runs. A tool call of a
  subagent never seen starts that subagent under its agent; a task names its subagent by the id the
  agent reports (`delegated_to`), else only the one stopped and unnamed subagent it can be, never one
  that runs; a task told before its subagent's start is kept for it (`pending_tasks`), and a start
  told late keeps it. A subagent's name is its task when told (cut to `view::TITLE_CHARS` on the
  graph, to the column's width in the details, whole in its accessibility name and tooltip), its type
  second; else its type; its rank among the same name (as far as the graph shows it) tells them apart. The status bar's last event is one of an agent shown, within `ACTIVE_GRACE`. Tokens and
  cost are the `usage` agent's numbers, priced by `activity::book` with the settings' table: "today" is
  the agent's (local midnight, `UsageToday::since_ms`; the app has no time zone), which is also the cut
  of the journal events the view takes (`intake::cut_ms`; 12 hours with an older agent). A session of
  the day without a terminal goes to the project whose folder holds its `cwd`. Text from the journals is untrusted:
  `graph::shown` writes invisible characters out and cuts it before it is drawn or named. A click
  selects only while its column shows (760 points); a terminal that opens by itself (a worktree's, a
  task's) leaves the view open; Ctrl+Shift+F, Z and the arrows wait; a drawer tab's shortcut closes
  the view and shows that tab. "Only active projects" (its header, `Settings::activity_only_active`)
  hides the projects where no agent works, waits for the user or did anything for 5 minutes
  (`stats::active_projects`); the hubs shown then share the whole room (`Layout::center_hubs`,
  `layout::arrangement`: centered rows), laid out again whenever that set or the room's shape changes, gliding there
  (or at once when still). Without it each hub keeps its own place. Wires link **groups**, not terminals, from
  inside the open one: in the header, the **+** after its linked projects adds a link, right-click
  on one removes it (two are shown, the others are in the menu of "+N"). A terminal always belongs to a group (`World::recover_cards`).
- **Tiles, not a canvas**: the open project's terminals share all the room between the header, the
  rail, the drawer and the status bar (`World::room`), as the leaves of one split tree per project
  (`Project::tiles`, saved in `layout.json`; a leaf holds tabs). No camera, zoom, minimap or free
  placement. Every project's tree holds exactly its cards, each once: `World::add_card`,
  `remove_card` and `move_card` keep it so, and `World::recover_cards` (after every dispatch and on
  load, skipped while the revision and the numbers of cards and projects stay the same) puts right
  whatever got out of step: change the world through its methods or `touch` it. A new terminal is placed by `World::settings`
  (`tiles::place`): Split splits the focused tile (else the last one) along its longer side, keeping
  `keep` of it, or makes a tab when a tile would get smaller than the smallest tile (in columns and
  rows of the terminal cell); Grid rebuilds an even grid, on add and on close. A terminal's grid
  follows its tile (`grid_for`), so tmux resizes with it. The lines between tiles are dragged
  (`Splitter::ratio_at`, no tile on either side below the smallest tile while there is room:
  `Tiles::side_mins`) or double-clicked (even). The tiles are laid out once per frame
  (`tiles::frame`), shared by the cards and the lines.
  Going to a terminal (`GoToCard`) opens its project and brings its tab to the front; nothing flies.
  Showing a terminal that hides the focused one (or the one the keyboard goes back to) leaves the
  keyboard to no terminal (`World::show_in_tile`, `visible_in_tile`): nothing is typed out of sight.
  While a reply is open, a terminal added in the background never splits the answered terminal's
  tile while there is another, never covers it with a tab, and a tab it makes stays behind
  (`Tiles::add_split_around`, `add_tab_with`).
- `layout.json` (version 3) still writes a `camera` and a `rect` on every card and project, never read:
  the version before tiles (v0.1.12) requires them and would set the file aside otherwise.
- The smallest tile is real columns and rows (`settings::MinTile`: 40 × 10 by default, 60 × 15,
  80 × 20; saved by size, older names read as the same size or the nearest): at 14 points of Hack
  (8.4 × 16.3 points a cell), 40 × 10 lets a usual window (1440 × 900) split a second terminal 60/40
  side by side and a third under the second; 80 × 20 needs a room about 1730 points wide for two side
  by side. `tiles_scene` in `tests/ui.rs` opens a 1440 × 900 window; `add_card` there lays its
  terminals out as a grid.
- A tree read from `layout.json` is repaired before use (`Tiles::sanitize`, run by `ensure`): no
  empty tile, no card twice, ratios and text sizes within bounds.
- Rearranging (`terminal_card/arrange.rs`, pure parts in `tiles/drop.rs`, `tiles/ask.rs`): a title bar
  or a tab dragged onto another tile docks at the closest edge or swaps in the middle
  (`Event::ArrangeTiles`, applied by `tiles::handle`, `tiles/actions.rs`); Escape or a release
  outside the other tiles cancels (that Escape is taken out of the input before egui or any field
  sees it, `App::route_input`: an open reply stays open), and a double click on a title bar (full screen) is not a drag. With "Choose each time" (and "Choose
  where…"), `NewCard`/`NewCardAt` keep the terminal pending until a zone is picked
  (`Event::NewCardSpot`, which also closes an open reply). Only a terminal asked for by hand in the
  open project asks (`TerminalCards::asks`): one with its own folder (a worktree's, a recipe's, a
  merge's), in another project, or asked for while one already waits is placed by the setting
  (Ask as Split), and a task's terminal never asks. A drag starts with the main button only, never
  from the title bar's buttons or "+N", nor while zones are shown; a tab leaves its own tile only once out of the
  title bar and 24 points away (`drop::drop_at`); the preview is the tile it gets (`drop::landing`).
  A terminal placed as said ("Split right"/"down" of the title bar's menu, `Event::SplitCard`; the
  arrow of Terminal; the zones) goes through `TerminalCards::create_card` and `World::add_card_at`,
  which makes it a tab when the new half would be under the smallest tile (`tiles::fits_beside`). A tab added without going to it stays behind
  the shown one (`Tiles::add_tab_with`). Tabs lay out left to right (`terminal_card/tabs.rs` `strip`:
  words, then names, then "+N"), never over the close button.
- **The "Keyboard shortcuts" window (`shortcuts/keymap.rs`, `sections()`) and the README tables
  list every shortcut and mouse gesture**: any change that adds, removes or alters one updates
  both in the same PR, including the wording of the rows around it.
- The rail (`spaces/rail.rs`) takes the whole height, drawn before every other panel
  (`App::rail_ui` sets its order). It lists projects in their saved order, never by activity:
  Ctrl+Shift+1 to 9 must not move. Below 1000 points of window width it shows collapsed without
  touching the saved choice (`World::rail_collapsed`).
- One header, 52 points high, holds all that is about the open project: name and menu, branch
  button, folder, the project's tokens and cost (`usage`; first to give way), links, Layout (`tiles/menu.rs`), new terminal (`App::header_ui` sets the order, `projects/header.rs` `fit`
  shares the room: what shrinks first, and what never goes, is decided and tested there). Nothing is
  drawn over the tiles except what rearranging shows (a dragged terminal's preview and the name
  that follows the pointer, the zones of "Choose each time"), the grips of the lines between tiles,
  and toasts; an empty project shows its two centered buttons. While the activity view is open, its own
  header replaces this one (title, "Only active projects", "Back to tiles"), and the toasts go over the
  bottom of its column. The branch button is there for any folder in git, and its blue dot says another worktree has
  something to review or to clean up.
- The header's menus are popups whose ids hold the project's: they close when another one opens. Any
  open popup keeps the keyboard from the terminals (`App::typing_elsewhere`), and a global shortcut
  closes it.
- "Your turn" (`queue`) sits at the top of the rail, above the projects, and takes at most 40 % of
  its height. A turn over already looked at (`Card::wait_seen`) is not listed, rings no bell, sends
  no notification and is not counted among the waiting. What displays or counts a wait reads
  `Card::status()`; what decides whether text can be typed (a reply: `Card::waits_for_message`), or
  whether to notify (`notifications::decide`: a new status, a new turn mark, a question after a
  message), reads the raw `info`. A reply open for a terminal keeps its wait unsettled
  (`World::engage`). Its rows never take the keyboard from a terminal: no arrow keys, Ctrl+Shift+J walks
  the list. What it lists is told there only: a project's bell rings for the rest (a long command
  that finished, `rail::rings`). Rows and buttons get their id from what they are about, so a click
  acts on the row pressed even if the rows moved since.
- A reply (`queue/reply.rs`) is offered only for `WaitingFor::Message`, always sent with
  `only_if_ready`, and belongs to a card's id, never to a row, and to the very agent it was opened for
  (`SessionInfo::message_to`, checked by the agent too; an older agent names none: no reply). Its field
  borrows the keyboard. While it is open (`World::replying_to`), with the keyboard (`reply_typing`) or
  not, only a click on a terminal or going to one (Ctrl+Shift+J, N, a row) gives a terminal the
  keyboard: what the filter or the drawer borrowed comes back to the field. Whatever closes it
  (Escape, the row leaving, a reply sent) leaves the keyboard to no terminal, so that what is typed on
  goes nowhere; a second Escape gives it back. Drafts stay in memory, one per terminal, never on disk.
- A key held down types nothing in a terminal that got the keyboard meanwhile (`shell/held_key.rs`):
  a key event on its way to a terminal is dropped only when it is surely a repeat of the last key
  pressed, whose press went elsewhere. In doubt it goes through: never lose typing. Compare keys by
  their place (`physical_key`): a key's name changes with the modifiers between press and release.
  Only a first press of Escape gives the keyboard back, never its repeats
  (`widgets::escape_pressed`).
- The agent's answers are handled, then overdue sends given up, in that order and even without a frame
  (`App::settle`, called from `logic`: a minimized or covered window draws none). Closing the window
  waits for a text on its way (`App::hold_close`), never longer than its time limit.
- One status bar, 44 points high (`App::status_ui` sets the order, `drawer/status_bar.rs` `fit`
  shares the room). Nothing shows there about the app itself while all is well; a problem shows with
  its button, gathered with the others behind one button when the bar is narrow, never out of reach.
  A status chip at zero hides unless it is filtered on, and while the pointer is over the chips
  nothing moves them: which ones show, their widths and what is on their right stay as they were.
  That is also why the filter's clear button is on their left. While the activity view is open, its
  figures replace the tabs, the filter and the chips (subagents and tool calls only when the agent sends
  the activity, and how many projects are hidden); the problems and the gear stay.
- One drawer, closed by default, one tab at a time (`drawer`). It always leaves 160 points to the
  tiles; a room under 340 points is shared in half. Text typed in it is kept in its slice, whatever
  the drawer does. What it draws goes in `Changes::body_ui` (list on the left, diff on the right, the
  news of a merge above the diff) and `Tasks::body_ui`.
- A diff is parsed once, when the agent answers, and its rows are measured once per width: a frame
  only goes through the rows in view (`changes/rows.rs`, `Page`). What changes under the reader (a new
  answer, the wrap, the width) keeps the first line in view. Only the text of a line is selected and
  copied, never its numbers nor its sign; invisible characters are written out (`<U+202E>`).
- Side by side (`diff::pairs`, `rows::View`), a row on screen holds up to two lines: the reader's place
  (`Place`) is a line of the diff, never a row on screen, so it survives the switch. A selection
  stays in the zone it started in (`Zone`). Under 700 points of drawer (`MIN_SIDES`) diffs show in one
  column without touching the saved choice; from there, the list gives way until both sides fit.
- The text of a commit starts with the header `changes::COMMIT_FORMAT` gives it; a line added there
  must be one an older app can show as it is, and one the app can do without.
- A field outside any window calls `widgets::borrow_keyboard`: the terminal loses the keyboard while
  it is typed in, and Escape (or closing the drawer) gives it back, without reaching the terminal.
- When the rail or the drawer takes or leaves room, or the window is resized, the tiles just fill
  the room that is left: nothing to frame, nothing remembered about a view.
- Global shortcuts are Ctrl+Shift+<key> (`GLOBAL` and `shortcut_of` in
  `features/shortcuts/keymap.rs`, which also feeds the shortcuts window: P, N, F, W, K, T (Tasks),
  Q (shows or hides "Your turn"), J (its next row), Z (full screen), A (the activity view), 1-9, arrows (the neighboring
  tile; with Alt, swap with it)); digits use the physical key so they work on AZERTY
  layouts. Z and the arrows stay with a text field that has the keyboard (redo, select words).
- **Full screen** (`Tiles::full_screen`, per project, saved): one terminal over the whole room, the
  tree untouched, its text size unchanged (the setting "Larger text in full screen" is off by default; `Tiles::full_screen_factor` is measured either way). Entering it closes the drawer while the setting "Close the bottom panel in full screen" is on, as it is by default (`Event::CloseDrawer`, handled by `drawer`), which can be opened again meanwhile without leaving full screen; leaving it never reopens the drawer. The tile's button, a double click on its title bar, Ctrl+Shift+Z or the header's
  "Back to layout" toggle it (`Event::ToggleFullScreen`, `tiles/actions.rs`). Escape stays with the
  terminal. Going to another terminal of the project on purpose (`GoToCard`, `ShowCard`:
  `World::show_in_tile`) moves it there, Ctrl+Shift+arrows included (deliberate navigation to the
  neighboring tile); statuses never do; closing the terminal leaves it. Ctrl+Shift+Alt+arrows (swap)
  do nothing while a terminal is full screen; a layout preset and "Even all sizes" leave it, so that
  the change is seen (`tiles::arrange`). A terminal made by hand (Terminal, Ctrl+Shift+N, a command,
  the arrow's entries, the zones, "Split right"/"down", a project's "New terminal here") leaves full
  screen first and gets the keyboard; one opening by itself (a worktree's, a recipe's, a merge's, a
  task's: `NewCard` with a folder, `NewTaskCard`) never changes full screen nor takes the keyboard:
  it takes its place in the layout behind (`TerminalCards::create_card`, `by_hand`). Its part
  of the header (`tiles/header.rs`) gives way in `projects::header::fit`, its button never.
- Text size per terminal (`Tiles::text_sizes`, 60..220 %): Ctrl+wheel over a terminal (nothing else
  uses Ctrl+wheel) or its title bar's menu (`Event::TextSize`); its title bar shows it when not 100 %,
  its room kept before the tabs are laid out (`size_chip`): names elide first. The coding agent's
  usage chip (model, tokens, cost) sits left of it the same way, but says its cost alone, then goes,
  before the tabs lose a readable name (`usage_chip`).
