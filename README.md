# tcanvas

[![CI](https://github.com/sasselin/tcanvas/actions/workflows/ci.yml/badge.svg)](https://github.com/sasselin/tcanvas/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/sasselin/tcanvas)](https://github.com/sasselin/tcanvas/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/sasselin/tcanvas/total)](https://github.com/sasselin/tcanvas/releases)
![Platforms: Windows (WSL), Linux](https://img.shields.io/badge/platforms-Windows%20(WSL)%20%7C%20Linux-informational)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

All your WSL terminals as **tiles** that share the whole window, project by project, the way a
tiling window manager or tmux panes do. Group them by project, link related projects, filter them, jump straight to
the one you need, and get notified when one of them gets stuck.
A project linked to a folder shows **changed files and their diffs live**, which makes it ideal
for watching what Claude (or any other AI agent) is doing while it works. For git projects it
also keeps the **worktrees** your agents work in, a **task list** they can read and add to, a
**"Your turn"** list of what needs you, and a **review and merge** of the branches they produce.

- Native Windows app (`tcanvas.exe`, Rust + egui/wgpu, terminal emulation by `alacritty_terminal`),
  also available as a native Linux app (tmux runs locally, no WSL involved).
- Every card is a **tmux** session inside WSL: close the app and your terminals keep running;
  reopen it and everything is still there.
- A small Linux agent (`tcanvas-agent`) watches the terminals and reports when one is
  "waiting for input", "failed" or "finished", and tracks file changes in linked folders.
- The interface is in English or French: **Settings > General > Language of the interface**
  picks one, or follows the Windows display language (the default; any language other than
  French falls back to English). `TCANVAS_LANG=en` or `TCANVAS_LANG=fr` overrides both.

![Demo: Claude Code at work alone in its project, two new terminals split its tile, Claude asks before running the tests, then its terminal goes full screen and back to the tiles](docs/screenshots/demo.gif)

## Features

- **Tiles**: the open project's terminals share all the room between the header and the status bar.
  One terminal takes it all; a new one splits the focused tile along its longer side (it keeps 60 %,
  a setting), or becomes a tab in it when the split would leave a tile smaller than 40 columns by
  10 rows (a setting too); drag the line between two tiles to share the room again, drag a title
  bar onto another tile to move or swap terminals, or pick a layout (main + stack, columns, rows,
  grid, main on top) from **Layout** in the header.
- **Projects as spaces**: each project has its own tiles, opened in one click from the rail
  on the left or with `Ctrl+Shift+1`…`9`. One of them is always open; closing it goes back to the
  last one visited.
- **A rail listing every project**, in the order you choose: what waits, runs, finished or is being
  written in each, the terminals of the open one, and chips to keep only the projects with an agent
  at work or with changes. It collapses to the projects where something waits.
- **Linked folder**: new terminals in a project open in its folder, picked with a WSL folder browser.
- **Live changes**: modified files, their diffs against `HEAD` with line numbers, in one column or
  side by side, and the branch's recent commits, file by file.
- **One header per project**: above the tiles, it holds all that is about the open project (its
  name and menu, branch and worktrees, folder, linked projects, new terminal).
- **Status and notifications**: waiting for input, failed, long command finished,
  terminal stopped, as in-app toasts, desktop notifications when the window is in the background
  (Windows toasts, D-Bus on Linux) and a pulsing border on the card.
- **Status filters, text filter and a "go to" palette** across all projects.
- **Links between projects** that go together (an API and its front end, the infra they run on):
  every project of the chain, linked directly or through others, is one click away in the
  header.
- **Clipboard** like Windows Terminal: selection copied on release, right-click or
  `Ctrl+Shift+V` to paste. Pasting an image (a screenshot...) saves it as a PNG and pastes its
  path, which coding agents such as Claude Code turn into an attachment.
- **Clean shutdown**: closing a terminal really stops its shell and every process it started.
  A terminal whose session ended offers **Restart** or **Remove**.
- **Coding agents at a glance**: with the hooks installed, a coding agent's card shows its last
  prompt in its title bar, and says when the agent waits for you.
- **Model, tokens and cost**: a Claude Code or Codex card shows its model, the tokens of its
  conversation (its subagents included) and what they would cost through the API; the header shows
  the project's total. It is an **API-equivalent estimate**: a subscription pays none of it. The
  prices are a table in **Settings > Costs** (a row per model family, editable, with defaults).
  Hover the card's chip for the tokens by kind, this task's and today's.
- **Commands and messages**: per project, commands that open a terminal running them,
  and quick messages typed into a terminal from its menu.
- **Worktrees**: the header's branch menu lists the open repository's worktrees and the terminals
  in each; cards show their branch; create a worktree from a project, with a per-repository recipe
  (`.tcanvas.toml`), and clean up merged ones.
- **Tasks**: a task list per project, kept outside the repository, that coding agents can read
  and add to; **Start** runs a task in its own worktree with a coding agent, and its status follows
  the agent.
- **Activity view** (`Ctrl+Shift+A`): every coding agent of every project, live, as a graph: what
  each one does, its subagents, the files they touch, a command that failed, who waits for you.
- **"Your turn"**: at the top of the rail, one list, across every project, of the questions,
  reviews, alerts and ready tasks waiting for you. Answer a coding agent that ended its turn right
  from its row.
- **Review and merge**: review a whole branch against its base, then merge it from the app,
  prepared aside and applied by a fast-forward. Nothing is ever pushed.
- **Persistent layout**: terminals, projects, links, the open project and every project's tiles are saved.
- **Updates from the app**: a new release shows a toast and an **Update** button with its
  release notes; one click downloads it, checks it against `SHA256SUMS`, swaps the binaries and
  restarts (terminals keep running). After an update, "What's new" lists the changes. Click the
  version at the bottom of the rail to read them again (development builds show the commits
  since the last release, e.g. `0.1.1+3-gd44468c`). `TCANVAS_NO_UPDATE_CHECK=1` turns the check off.

![A project's space: the rail with every project, Claude Code asking before running the tests in a large tile next to two stacked ones, and its header with the branch, the folder and the linked projects](docs/screenshots/project.png)

![Seven terminals in a grid of six tiles: two of them are tabs of one tile](docs/screenshots/six.png)

![Claude Code in full screen, its text at its own size; the header offers the way back to the layout](docs/screenshots/zoom.png)

![The Layout menu of the header: main + stack, columns, rows, grid, main on top, even all sizes, and the layout settings](docs/screenshots/menu.png)

![The Settings window: where a new terminal goes, the room the split terminal keeps, larger text in full screen, the smallest tile](docs/screenshots/settings.png)

![Settings > Costs: the price table behind the estimated costs, per model family](docs/screenshots/settings-costs.png)

![Linking a folder to a new project: the WSL folder browser, git repositories marked](docs/screenshots/folder.png)

![The "Changes" panel: uncommitted files, a live diff and the recent commits](docs/screenshots/changes.png)

![The same file side by side: the old text on the left, the new one on the right](docs/screenshots/side-by-side.png)

![A commit in the "Changes" panel: its message, its files and the diff of the first one](docs/screenshots/commit.png)

![The "go to" palette (Ctrl+Shift+P), across every project](docs/screenshots/jump.png)

![The keyboard shortcuts window (Ctrl+Shift+K): every shortcut and mouse gesture](docs/screenshots/shortcuts.png)

![An update is out: the button in the rail, the toast and the release notes before updating](docs/screenshots/update.png)

## Install

### Windows

Requires WSL with a Linux distribution (`wsl --install` in PowerShell) and, inside it,
`tmux` ≥ 3.0 (`sudo apt install tmux`; the app says so if it is missing). Any shell works.

- **winget** (recommended; `winget upgrade` keeps it up to date):
  ```powershell
  winget install sasselin.tcanvas
  ```
- **Installer**: download `tcanvas-<version>-setup-x64.exe` from the
  [latest release](https://github.com/sasselin/tcanvas/releases/latest). It installs for the
  current user (no admin rights), adds a Start menu entry and an uninstaller. The installer is not
  signed yet, so SmartScreen may warn: **More info** > **Run anyway**.
- **Portable**: `tcanvas.exe` from the same page, run it from anywhere.

The exe is self-contained: it embeds a static Linux build of the agent and installs it into the
default WSL distro on startup (`~/.local/bin/tcanvas-agent`), updating it whenever the exe
changes.

### Linux

Requires `tmux` ≥ 3.0 and a Wayland or X11 desktop (X11 also needs `libxkbcommon-x11`).
Download `tcanvas-<version>-linux-x86_64.tar.gz` from the
[latest release](https://github.com/sasselin/tcanvas/releases/latest), then:

```sh
tar xzf tcanvas-*-linux-x86_64.tar.gz && cd tcanvas-*-linux-x86_64 && ./install.sh
```

It copies `tcanvas` and `tcanvas-agent` to `~/.local/bin` and adds a menu entry;
`./install.sh --uninstall` removes them. Running `./tcanvas` from the extracted folder works too.

### Verify a download (optional)

Every release file is built by this repository's CI, with a build attestation and a line in
`SHA256SUMS`:

```sh
gh attestation verify tcanvas-<version>-setup-x64.exe -R sasselin/tcanvas
```

### Hooks

Optional. Click **Install** next to "hooks", at the bottom right, or in a terminal (in WSL on Windows):

```sh
tcanvas-agent install-hooks      # shell hooks + coding agent hooks
tcanvas-agent uninstall-hooks    # removes the coding agent hooks
```

- **Shell hooks**, for **bash** (≥ 5.0) or **zsh**: command exit codes and durations. One line
  is added to `~/.bashrc` or `~/.zshrc` (following `$SHELL`).
- **Coding agent hooks**, for the agents found in your home: Claude Code
  (`~/.claude/settings.json`), Codex (`~/.codex/hooks.json`, approve them once with `/hooks`),
  Gemini CLI (`~/.gemini/settings.json`), Copilot CLI (`~/.copilot/hooks/tcanvas.json`) and
  Qwen Code (`~/.qwen/settings.json`). They run `tcanvas-agent hook <event>`, so a card shows
  "waiting for input" as soon as the agent finishes its turn or asks for a permission. Your
  own settings and hooks are kept, and the original file is saved as `*.tcanvas.bak`. Outside
  tcanvas the hook exits at once and does nothing. Without these hooks, a known coding agent
  is shown as waiting after a few seconds without screen output. They also give a card its
  agent's last prompt, and let a started task's status follow its agent.
- **Tokens and cost** come from the same hooks: Claude Code's transcript (and its subagents'),
  named by its hook, is read as it grows; Codex reports each model request to a
  `PostModelRequest` hook, which writes its tokens to `~/.local/state/tcanvas/usage/codex/`.
  Codex asks once to trust the changed hooks file after an update adds this hook. Today's totals
  survive a restart: the conversations seen in tcanvas's terminals are listed per day in
  `~/.local/state/tcanvas/usage/` (kept a week). Only tcanvas's own terminals are counted.
- The same hooks keep a short **activity journal** per terminal
  (`~/.local/state/tcanvas/activity/`): each prompt you submit (not its text, only the folder),
  each tool call that ended (its name, whether it failed when the agent says so, and a short
  target: a file path, a command's first line, a search pattern, a URL's host, a delegated
  task's description and the id of the subagent it went to) and, for Claude Code and Codex, each subagent that starts or stops
  (`SubagentStart`, `SubagentStop`). Never a tool's output nor a file's contents, and what looks
  like a secret in a target (a password in a URL, `Authorization:` and `Bearer` values,
  `API_KEY=...`, `--password ...`, long tokens) is masked as `***`. Each journal is capped in
  size; when the agent starts and whenever the app starts watching, journals untouched for two
  days are removed. An install from an older version shows "hooks" again: **Update** adds the
  subagent events and Codex's `PostModelRequest` (Codex asks once to approve the changed hooks).

The **task integration** is a separate opt-in: **Enable** in the Tasks panel, or
`tcanvas-agent install-hooks --tasks` (`uninstall-hooks --tasks` removes it). For each coding
agent found it adds a session start hook that hands the agent the project's open tasks
(`tcanvas-agent task prime`), and for Claude Code and Codex a `tcanvas-tasks` skill describing the
`tcanvas-agent task` commands (`~/.claude/skills/`, `~/.agents/skills/`). A skill file you edited
is never overwritten nor removed.

### Building from source

Windows exe (cross-compiled from WSL or Linux):

```sh
rustup target add x86_64-pc-windows-gnu x86_64-unknown-linux-musl
sudo apt install mingw-w64
cargo build --release --target x86_64-pc-windows-gnu -p tcanvas
# → target/x86_64-pc-windows-gnu/release/tcanvas.exe (the musl agent is built and embedded by build.rs)
sudo apt install nsis              # optional: the installer
makensis -DVERSION=0.0.0 -DEXE="$PWD/target/x86_64-pc-windows-gnu/release/tcanvas.exe" installer/tcanvas.nsi
```

Linux app (the agent must sit next to it or be in the `PATH`):

```sh
cargo build --release -p tcanvas -p tcanvas-agent
./target/release/tcanvas
```

Agent commands: `tcanvas-agent` (server mode, used by the app), `tcanvas-agent install-hooks
[--tasks]`, `tcanvas-agent uninstall-hooks [--tasks]`, `tcanvas-agent hook <event>` (called by
coding agent hooks), `tcanvas-agent hooks [bash|zsh]` (print the hooks without installing them),
`tcanvas-agent kill <session>` (stop every process of a session, then the session itself),
`tcanvas-agent task <command>` (the current project's task list, see [Tasks](#tasks)),
`tcanvas-agent projects [--json]` and `tcanvas-agent install-dispatcher <folder>` (see
[Dispatcher](#dispatcher)).

## Usage

| Gesture | Effect |
|---|---|
| **Terminal** at the right of the header · big button in the middle of an empty project | New terminal in the open project (in its linked folder): it splits the focused tile, or becomes a tab in it when that tile is too small (`Ctrl+Shift+N`; without any project, one is created for it). While a terminal is full screen, any terminal made by hand goes back to the layout first, so you see where it went |
| Arrow next to **Terminal** | For this terminal only: **Split the active one, right** · **down**, **New tab in the active one**, **Choose where…** (zones over the active tile: click left, right, above, below or as a tab to put it there; **Cancel** or `Esc` gives it up); then **Terminal in a worktree…** (git folders), one of the project's commands, **Edit commands…** |
| **Layout** in the header | Rearrange the project's terminals (two or more): **Main + stack**, **Columns**, **Rows**, **Grid**, **Main on top** (in their order, tabs taken apart), **Even all sizes**; these go back to the layout from full screen. **Layout settings…** is always there |
| **Project** at the bottom of the rail | New empty project, opened and ready to be named |
| Click a terminal | Give it the keyboard |
| Drag the line between two terminals · **double-click** it | Resize them (the terminals follow, kept after a restart) · the same size for both |
| A tab in a title bar | Show that terminal, with the keyboard (tabs that do not fit are behind **+N**) |
| Drag a title bar or a tab onto another terminal | Near an edge: put it on that side, half of that tile (a preview shows where) · in the middle: swap the two. `Esc`, or a release outside the other tiles, cancels |
| Right-click the title bar → **Move to** | Send the terminal to another project |
| Cross on the title bar | Close the terminal after confirmation: the shell and **all** its processes; its room goes back to its neighbor |
| Right-click the title bar or a tab (on **+N**: the shown terminal's) | **Split right**, **split down** (a new terminal beside this one), full screen, larger, smaller or normal text, then rename, move to, **send a message** (the project's quick messages), close |
| Full screen button on the title bar (left of the cross) · **double-click** the title bar | **Full screen**: only that terminal, over all the room, its text keeps its size unless the setting **Larger text in full screen** (off by default) is ticked, which keeps about as many columns as in the tile; the header says so; it closes the bottom panel (the setting **Close the bottom panel in full screen**, on by default; open it again and full screen stays). The same again, or **Back to layout** in the header (`Ctrl+Shift+Z`), shows the tiles as they were. Going to another terminal of the project (Your turn, Go to, the rail, `Ctrl+Shift+arrows`) takes the full screen to it; swapping (`Ctrl+Shift+Alt+arrows`) does nothing meanwhile; a terminal that opens by itself (a worktree's, a task's) takes its place behind, never the full screen nor the keyboard; Esc stays with the terminal |
| `Ctrl` + wheel over a terminal | Its text larger or smaller, by 10 % (60 to 220 %); the title bar shows its size when it is not 100 %, kept after a restart |
| Right-click inside a terminal · Alt + right-click | Paste · tmux's own menu |
| **Branch button** in the header (git folders) | Menu of the repository's worktrees: a worktree shows its changes, a terminal goes to it, **Review** reviews that branch; then **New worktree…** and **Clean up worktrees…**. A blue dot: another worktree has commits to review, or something can be cleaned up |
| Link button (a plus) after the linked projects in the header | **Link** the open project to another one, picked in a searchable list (arrows, Enter, Esc) |
| Click a linked project in the header · right-click | Open that project · **remove the link** (for one linked through another, says which) |
| **+N** after the linked projects | Menu of the others: click one to open it, its cross removes the link |
| Project name in the header: **double-click** · right-click, or the **...** button | **rename in place** (Enter or a click elsewhere confirms, Esc cancels) · menu: new terminal here, new worktree (git folders), rename, linked folder, color, **close the project** and all its terminals, after confirmation (lists the running commands) |
| Folder in the header | **Link a folder**: a picker that browses WSL (breadcrumb, home and parent folder, recent folders, filter, git marker, editable path), opened on the folder of one of the project's terminals; **Unlink** removes it |
| **Changes n** · **Tasks n**, at the bottom | Open the panel above the status bar on the changed files, the recent commits and their diffs, live · on the project's tasks (`Ctrl+Shift+T`). One at a time; click again, or **Close**, to close it |
| The panel's top edge: drag it · **double-click** it | Resize it (kept after a restart) · back to the default size. **Enlarge** gives it most of the room. It always leaves some to the tiles |
| Changes panel: drag the line between the list and the diff · **double-click** it | Resize them · back to the default size (kept after a restart) |
| A commit in the Changes panel · one of its files | Unfold its message and its files, the first one shown · show the diff of that file |
| **Show all** *n* in the Changes panel | List every uncommitted file, not only the first five (the one shown is always listed) |
| Drag over the lines of a diff | Select them: copying takes their text, without line numbers nor signs. Side by side, the selection stays on the side it started on |
| **Unified** · **Side by side** in the Changes panel | Show removed and added lines in one column · the old text on the left, the new one on the right (kept after a restart). Both sides scroll together |
| **Wrap** in the Changes panel | Continue long diff lines on the next row instead of scrolling sideways |
| Magnifier at the bottom | The text filter (`Ctrl+Shift+F`) |
| Gear at the right end of the status bar | **Settings**: in General, the language of the interface (the system's, English or French, applied at once) and **Animate the activity view** (on by default; off, the graph stays still and is drawn again on each event), **Let agents start tasks** (off by default; **New dispatcher** turns it on) and **New dispatcher** (see [Dispatcher](#dispatcher)); in Layout, where a new terminal goes (split, grid, choose each time), the share the split one keeps, larger text in full screen (off by default), closing the bottom panel in full screen (on by default), the smallest tile (also **Layout settings…** in the Layout menu, which opens on Layout) |
| *n* **waiting**, *n* **idle**... at the bottom · Ctrl+click | Dim the terminals in other statuses · add it to the filter |
| A project in the rail | **Open that project alone**, its tiles as they were; the other projects are hidden. Amber disc: something waits for you there, green disc: something runs, bell: a long command finished and you have not looked at it yet, pencil: files are being written there |
| Drag a project in the rail · right-click | Move it (and its `Ctrl+Shift+1`…`9`) · the project's menu, and **sort** them all by name |
| A terminal under the open project in the rail | Go to it |
| **All** · **Agents** · **Modified** in the rail | List every project · those where a coding agent works or waits · those whose linked folder has changes |
| Rail button (top of the rail) | Collapse or expand the rail (kept after a restart). Collapsed: the count of "Your turn" (click: go to the next row) and one square per project where something waits, plus the open one; **+N** expands it; the **Activity** icon at its top, under the one of **Go to**, opens the activity view. A window under 1000 points wide shows it collapsed, and it can still be expanded there |
| **Go to** at the top of the rail | The "Go to" palette (`Ctrl+Shift+P`) |
| **Activity** at the bottom of the rail (expanded) | The **activity view** (`Ctrl+Shift+A`), in the room of the tiles: every coding agent of every project, live. Each project is a hub, its agents hang on it (circle Claude Code, hexagon Codex, diamond Gemini CLI, square the others; green at work, amber waiting for you, a `?` when it asks something, hollow when idle), their subagents on them, and the files they touch glow, then fade. A failed command rings red and says "failed". **Only active projects** at the top hides the projects where no agent works, waits for you or did anything in the last five minutes (kept after a restart). The terminals keep running behind it; **Back to tiles** at the top, or `Esc`, closes it |
| Activity view: hover a node · click an agent · **double-click** it | Dim everything but what it is linked to · its details on the right (its prompt, what it does, its subagents; in a window too narrow for them, a click does nothing), with **Go to its terminal** and **Open project** · go to its terminal. `Esc` closes the details, then the view |
| Version at the bottom of the rail | What's new, and every earlier version |
| A row of **Your turn**, at the top of the rail | Go to that terminal, or show that task |
| **review** on a task of "Your turn" · right-click the row | Review its branch · menu: its terminal, a reply to its agent, its review |
| **reply** on a row of "Your turn" | Answer that coding agent from the list, its terminal in view |
| `Enter` · `Shift+Enter` · `Escape` in a reply | Send it · new line · close it, its text is kept (again: the keyboard goes back to the terminal that had it) |
| **Next** · **Hide** / **Show** next to "Your turn" | Go to the next row (`Ctrl+Shift+J`) · hide or show the list (`Ctrl+Shift+Q`, kept after a restart) |
| *n* **tasks ready to start** in "Your turn" | List them one by one, or only their number again |

Global shortcuts (they work even when a terminal has the keyboard):

| Shortcut | Effect |
|---|---|
| `Ctrl+Shift+1` … `9` | Open project 1 to 9 (number shown in the rail; physical keys, so AZERTY works too) |
| `Ctrl+Shift+P` | "Go to" palette: terminals **and projects** from every space (opens the right project) |
| `Ctrl+Shift+N` | New terminal |
| `Ctrl+Shift+W` | Close the focused terminal (confirmation: Enter closes, Esc cancels) |
| `Ctrl+Shift+F` | Filter: the other terminals are dimmed (Enter: show a match hidden behind a tab, Esc: back to the terminal) |
| `Ctrl+Shift+T` | Open or close the Tasks panel |
| `Ctrl+Shift+Q` | Show or hide the "Your turn" list, in the rail (expanded if it was collapsed) |
| `Ctrl+Shift+J` | Go to the next item of the "Your turn" list, even hidden (from a reply: the row after it, the text is kept) |
| `Ctrl+Shift+K` | Every shortcut and mouse gesture (also the keyboard button at the bottom of the rail, or the "Go to" palette) |
| `Ctrl+Shift+Z` | Full screen for the focused terminal, or back to the layout |
| `Ctrl+Shift+A` | Open or close the activity view: every coding agent of every project, live |
| `Ctrl+Shift+arrows` · `Ctrl+Shift+Alt+arrows` | Go to the terminal in the tile on that side · swap the focused terminal with it |

Ctrl+C, Ctrl+K, Ctrl+P, Ctrl+plus/minus, Esc, Tab… go to the terminal. Ctrl+V and `Ctrl+Shift+V` paste (an image pastes the path of a saved PNG).
A mouse selection (in tmux) is copied to the system clipboard; `Ctrl+Shift+C` never sends ^C.

**Spaces**: each project has its own tiles. Only one is visible at a time; a terminal created
while a project is open belongs to it. A project opens with its tiles as they were; the open project
and every project's tiles are saved. The header above the tiles is all about it. In a narrow window its parts shrink in this order: the folder, the
branch, the linked projects (into **+N**), the text of **Layout**, then of **Terminal**, then the name. A tmux session found without a card, or a terminal an older version kept outside
any project, goes to a project named **Recovered terminals**.

**Tiles**: a split tree per project, each split side by side or stacked, with its share of the
room. A new terminal splits the focused tile (or the last one) along its longer side: the terminal
that was there keeps 60 % of it, the new one gets the rest, and the other tiles do not move. When
the new tile would be smaller than 40 columns by 10 rows, the other direction is tried, else the new
terminal becomes a tab of that tile, named in its title bar. Closing a terminal gives its room back
to its neighbor. Dragging the line between two tiles never makes any tile on either side smaller than
that while there is room for it. The share, the smallest tile and an even grid instead of splits are in **Settings**
(the gear at the right end of the status bar).

**Mouse wheel**: it scrolls whatever is under the pointer (terminal, even without the keyboard,
panel, list, menu, window).

**Status bar**: on the left, what opens the Changes and the Tasks, and the text filter; on the right,
one chip per status some terminal of the open space has, with its count. When something is
wrong with tcanvas itself it says so at the right end, with the button that fixes it: the hooks are
missing (**Install**), the agent is missing (**Retry**), tmux is missing, the layout could not be saved.
In a narrow window the texts shrink to their icons and the problems gather behind one button.

**Filter**: a click on a status chip keeps only that status (Ctrl+click: combine): the other
terminals are dimmed, never hidden, and a match hidden behind a tab is shown; click again, or
**Clear filter**, to remove the filter.

**Links**: a link goes both ways, and the header lists the whole chain: with A linked
to B and B to C, A offers both B and C. C then depends on the link with B; give A its own link to
C to keep it.

**Linked folder and changes**: new terminals in a linked project open in its folder. The agent scans
the folder every 2 s (`git status` + `git diff HEAD`, untracked files included, without ever
locking the index). The **Changes** panel lists uncommitted files, most recent first, with
`+/−` counts; files touched in the last few seconds are highlighted. Below them, the branch's
recent commits; click a file to see its diff, or a commit to unfold its message and its files. Every
line has its old and new numbers; a file that is new, deleted, renamed, binary or too large to be
shown whole says so. **Side by side** puts removed lines in front of those that replace them; it needs
a panel at least 700 points wide (the list of files gives it room), and comes back by itself when
the window is wide enough again. With **Follow** (on by default), the
diff of the latest modified file or commit shows up on its own; clicking a file or a commit
stops following.
A pencil on another project in the rail means files are being written there right now. Outside git: list
of files modified since tracking started, without diffs.

**Closing**: `tcanvas-agent kill` really stops everything: the shells' descendants, processes from
the same session (`nohup`), and those that detached (`setsid`, daemons), found through their
`TMUX_PANE`. SIGHUP + SIGTERM first, SIGKILL for the stubborn ones, then a check that nothing is
left.

**Notifications**: a toast in the app and a pulsing border on the card (plus a desktop
notification, Windows toast or D-Bus on Linux, when the window is in the background) when a
terminal waits for an answer (`[y/N]`,
`password:`…), fails (exit code ≠ 0, except Ctrl+C), finishes a command that took more than 30 s,
or stops. Nothing if you are already looking at that terminal. In-app notices also confirm a
copy, or that a terminal moved to another project (click: go there), without any alert.

![The activity view, live: tool calls spark to the files they touch, model requests run up the lines as grains, and the column on the right counts today's tokens and cost](docs/screenshots/activity.webp)

![The activity view: each project a hub with its cost today, its Claude Code agents on it with their subagents and the files they touch; one agent waits for an answer, another's command failed, and its details show on the right with this task's tokens and cost](docs/screenshots/activity.png)

**Activity view** (`Ctrl+Shift+A`, or **Activity** in the rail): the room of the tiles shows every
coding agent of every project at once, from what their hooks report. Each project is a hub; its
agents hang on it, their subagents on them (named after the task they were given when the agent
says, their type second, else by their type: `general-purpose`, `Explore`), and every file they touch glows, then fades after two minutes. Each tool call travels as a
spark to its file, or rings around its agent (red when it failed, with the word "failed"). Next to
an agent: what it does while it works, or that it waits for you (amber). Click an agent for its
prompt, what it does and its subagents, with the way to its terminal. The status bar counts the
agents at work, the subagents, the waits and the tool calls per minute, and shows the latest event
of a project shown, within the last five minutes. **Only active projects** keeps the projects where
an agent works, waits or did something in the last five minutes, laid out again over the whole room
(one alone in the middle) whenever that set or the room's shape changes. What happened before the view
opened (the last events of each journal, since midnight) builds the graph without moving;
only what happens next moves.
With Claude Code and Codex, the view also shows their **tokens and estimated cost** (the
API-equivalent estimate of Settings > Costs, never a bill): the thicker a line, the more tokens went
through it in the last minute, and each model request runs up it as a grain; each hub says its
project's cost today. The column on the right gives today (since local midnight, closed terminals
included), with a line of the last minute's tokens, the cost per hour at that pace and the split by
coding agent; then each project's tokens and cost, largest first. A selected agent shows this task's
tokens (input, output, cache) and cost, its subagents included, and each live subagent's cost.

Nothing is drawn faster than needed: at full rate only while something travels, about 30 frames a
second while glows only breathe, once a second in a window
without the focus. **Animate the activity view** in Settings turns the motion off.

The icon (`assets/icon.svg`, with an `icon-small.svg` variant for 16–32 px) is embedded in the
Windows exe (`crates/app/build.rs`, `embed-resource` + mingw-w64's `windres`) and in the window.
To regenerate the PNGs and the ICO: `sudo apt install librsvg2-bin imagemagick`, then
`rsvg-convert -w N` and `convert icon-*.png icon.ico`.

## Worktrees, tasks and reviews

Coding agents work best on their own branch, in their own folder. tcanvas keeps those folders
(git worktrees) in view, gives each project a task list the agents share, tells you whose turn it
is, and lets you review and merge what they did. Everything here is local: nothing is pushed or
fetched.

### Project commands and quick messages

The arrow next to the **Terminal** button opens a terminal that runs one of the project's
**commands** (`claude`, `npm run dev`...): the command runs once, through your shell, in
the project's folder, and the shell stays when it ends. **Quick messages** are a project's canned
texts ("Commit your changes with a clear message"): right-click a terminal's title bar, **Send a
message**, and the text is typed into that terminal as one paste, followed by Enter if the message
asks for it.

### Worktrees

![The branch menu: each worktree of the repository with its branch, ahead/behind counts and its terminals; the cards show their branch](docs/screenshots/worktrees.png)

When the open project's folder is in a git repository, the header shows its branch and how many other
worktrees there are. The menu of that button lists them: branch, folder, uncommitted changes (a
pencil), commits ahead of and behind the default branch (↑↓), **merged**, **locked**, **missing**,
and the terminals working in each (click one to go there). The one the Changes panel shows is marked.
A blue dot on the button says another worktree has commits to review, or something can go. Every card
shows its branch in a badge (with the worktree's folder when it is not the main checkout).

- **New worktree…** (in that menu and the project's, **Terminal in a worktree…** in the arrow's) creates a worktree on
  a new or an existing branch, from the default branch or another base, in
  `.claude/worktrees/<name>` by default (the location is editable and kept per project), applies the
  repository's recipe (below) and opens a terminal there, a shell or one of the project's commands.
  When git does not ignore that folder, the dialog offers to add it to `.git/info/exclude`.
- **Clean up worktrees…** lists what can go: worktrees whose branch is merged into the default branch, with
  no uncommitted or untracked change, no terminal and no program running in them, and merged
  branches without a worktree; everything else is listed as kept, with the reason. Removing asks
  for a confirmation that lists the folders, the branches and the ignored files that go with
  them (`.env`, build outputs, local databases...). Nothing is forced: git refuses if a change
  shows up meanwhile. Worktrees whose folder is already gone can be pruned.

#### Worktree recipe

A fresh worktree lacks what git does not check out (`.env`, installed
dependencies, a local database). A repository describes what a new worktree needs in
`.tcanvas.toml`, at the root of its main checkout. The file is optional and read from the
disk, not from git history: commit it to share it, or keep it to yourself with a line
`.tcanvas.toml` in the repository's `.git/info/exclude`.

```toml
[worktree]
copy = [".env", "config/*.local"]   # copied (folders whole, permissions kept)
symlink = ["node_modules"]          # linked to the main checkout's copy
setup = "npm run db:seed"           # run in the new terminal, before the chosen command
```

The recipe is read from the main checkout's working tree as it is when the worktree is created,
not from the new branch. When the new-worktree dialog creates a worktree, the agent copies and
links right after `git worktree add`, and the dialog lists each pattern with what it matches
beforehand, then what was done (a path already in the worktree, such as a tracked file, is never
replaced). The new terminal opens once the copies and links are done, when it has a command to
run. The folders in the repository's Claude Code settings (`.claude/settings.json`,
`worktree.symlinkDirectories`) are linked too. Unknown keys are ignored; a malformed file, or one
that is not a regular file (a symbolic link, a FIFO), is reported and the worktree is still
created, without it.

- **Patterns** are relative to the main checkout: `*` and `?` within a path component, `**` for
  any number of folders, everything else literal. Wildcards skip hidden names unless the
  pattern starts with `.` (`.env*`), `**` skips hidden folders, and nothing ever matches `.git`,
  goes through a symbolic link or into another repository or worktree. Absolute paths, `~`, `..`,
  `.git`, `[ ] { }` and `\` are refused.
- **Copies** keep permissions, copy a symbolic link as a link when it points inside the main
  checkout (and skip it otherwise), and stop after 4 GB or 200,000 entries in all.
- **Links** are absolute (`<worktree>/node_modules -> <main checkout>/node_modules`), so they
  survive `git worktree move`. A linked folder is shared, writable state: installing dependencies
  in one worktree changes the main checkout's folder, and every worktree linked to it. Never a
  link to another repository or worktree, nor to a folder holding the new worktree. Removing the
  worktree deletes the link, never what it points to.
  For the cleanup window to offer such a worktree, git must ignore the link: write `node_modules`
  in `.gitignore`, not `node_modules/` (a trailing slash only matches real folders, and a link
  is not one); otherwise the link counts as an untracked file and the worktree is kept.
- **Setup** comes from the repository, so it never runs on its own: the dialog shows the whole
  command, and it runs only when **Run this setup command** is ticked. The tick starts off until
  you accepted that exact command for that repository once (remembered in tcanvas' own settings,
  as a hash; an edited command asks again). Acceptance covers the command text only:
  `setup = "./scripts/setup.sh"` accepted once keeps running after the script itself changes.
  Characters that would not show (escape sequences, bidirectional marks...) are spelled out in
  the dialog. It runs in the new terminal's shell, its output in the card; the chosen command
  runs after it only if it succeeded (its last command's status).

### Tasks

![The Tasks panel of a project: tasks by status, priorities, a task waiting for another, ready ones, notes](docs/screenshots/tasks.png)

**Tasks** at the bottom (`Ctrl+Shift+T`) opens the task list of the open project: a
title, a Markdown description, a priority, notes (yours or an agent's) and the tasks it waits for,
sorted by status: inbox, to do, active, review, done, canceled. A task whose dependencies are all
done is marked **ready**. Type a title in the panel to add a task to the inbox.

The list is kept **outside the repository**, in `~/.local/share/tcanvas/tasks/` (in WSL on
Windows; files only you can read): it is never committed, survives branch switches, and every
worktree of a repository shares one list (a folder outside git has its own).

Coding agents use it from their terminal with `tcanvas-agent task` (`list`, `show`, `add`, `note`,
`status`, `dep`; `tcanvas-agent task --help` lists them). They append, never rewrite: an agent can
read tasks, file new ones, add notes and dependencies, and move a task to active or review; it
cannot edit a title or a description, remove a task, or close one (done and canceled are yours,
in the panel). With the [task integration](#hooks) enabled, each new agent session starts with the
project's open tasks, and Claude Code and Codex get a skill describing these commands.

### Starting a task

![Starting a task: a new worktree on its own branch, and the command that starts the coding agent with the task as its prompt](docs/screenshots/task-start.png)

**Start** on a task creates its worktree on a new branch (`task/<title>-<ref>`, from the default
branch; the prefix is a project setting), applies the recipe, and opens a card there that runs the
project's **task command**: the project command ticked **Starts the project's tasks**, chosen the
first time. A confirmation shows the branch, the folder, the command and the prompt the agent
receives (it can be skipped for the project, except when a dependency is not finished). Outside git,
the command runs in the project's folder. The task's card shows the task in its title bar; the
task's row offers **Go to**, or **Resume** once the card is closed. Cards that start tasks need a
bash or zsh login shell.

The task's text is data, never part of a command line. In the task command, `{task}` (the
prompt), `{task_ref}`, `{task_title}` and `{task_file}` (a file holding the prompt) are accepted
only as words of their own, outside quotes, and become quoted variables: `claude {task}` runs
`claude "$TCANVAS_TASK"`. Any other use is refused; write the variable yourself instead, e.g.
`bash -c 'claude "$TCANVAS_TASK"'`.

The task's status then **follows its agent** (with the coding agent hooks installed): a new prompt
moves it to active, and the end of a turn that committed, with the branch ahead of its base, moves
it to review. Nothing ever moves a task to done or canceled, and a status you set by hand stays
until the agent's next prompt.

### Dispatcher

A dispatcher is one coding agent session (Claude Code) that knows every tcanvas project: tell it a
job in plain words ("in shop, fix the invoice bug from the last email") and it finds the project,
gathers the context with your own connectors and the project's code, writes one task there and
starts it, as **Start** does. When something is missing it asks you instead of guessing. It starts
work and never merges nor pushes: every result goes through your review.

- The app shares its projects with WSL (`~/.local/share/tcanvas/projects.json`, only you can read
  it; a folder written `~/...` is read in your WSL home); `tcanvas-agent projects` lists them.
- Every `tcanvas-agent task` command takes `--project <id|name|folder>` to work on another
  project's list; `list`, `show` and `prime` also take a unique start of a name, the commands
  that write need the id, the whole name or a folder. `task add --title-stdin` reads the title
  from the standard input (with `--description-stdin` too: the first line is the title, the rest
  the description), so that no text gathered from elsewhere lands in a command line.
- `tcanvas-agent task start <ref> --project <p>` asks the running app to start a task (an inbox or
  todo task with nothing to wait for, never started before). Refused when the app is not running,
  and limited: at most 6 starts an hour and 3 tasks started this way still running (while their
  terminal is open, or until they reach review). Exit code 3: no answer in time, the task is still
  starting (`task show` tells). Each refusal says what you must do (for instance "the project has
  no task command: set one in its Tasks tab"), and `--json` prints one JSON object whatever
  happens.
- `tcanvas-agent install-dispatcher <folder>` prepares the dispatcher's own folder: the
  `tcanvas-dispatch` skill in `<folder>/.claude/skills/`, a short `CLAUDE.md` and a
  `.claude/settings.json` that lets Claude Code run `tcanvas-agent projects` and `tcanvas-agent
  task` there without asking each time (the last two only if there are none; never in your home's
  settings).

**Settings > General > New dispatcher** makes it once: the agent prepares the WSL folder
`~/tcanvas-dispatcher` as above, then a project named **Dispatcher** opens on it with a terminal
running Claude Code, and **Let agents start tasks** is turned on. Once it exists, the same button
(**Open the dispatcher**) goes to it. Its waits are those of any coding agent: amber, in "Your
turn".

Only the dispatcher's own terminals (the terminals of that project) may start tasks, and only while
**Let agents start tasks** is on (it is off by default, and turning it off refuses the starts not
launched yet). Mind what it means: a task it starts runs the project's task command, with all that
command's permissions, on text the dispatcher gathered from issues, mails and chats. A start goes
through the same plan, worktree, recipe and links as **Start**, without any dialog: what would need
you (no task command yet, a dependency not finished, a branch checked out again, no git repository,
the main checkout as the task's folder, a problem in the plan) refuses the start instead, and a
start that fails says why in a toast. Its terminal opens in the background: you keep the keyboard,
the open project, full screen, the activity view and, in Grid, the open project's grid (it becomes
a tab behind). A toast says it, and the task gets a note. The app also allows one start per task at
a time and at most 12 accepted an hour.

### "Your turn"

![The "Your turn" list at the top of the rail: a question waiting for an answer, a task to review, failed terminals, tasks ready to start](docs/screenshots/queue.png)

**Your turn**, at the top of the rail, is one list, across every project, of what needs you:
agents and terminals waiting for your answer, tasks in review, then failed or stopped terminals
you have not looked at, the longest waiting first. Each row names the terminal or the task, its
project, and how long it has waited (for a terminal, since the app saw it wait). Click one to go
there; `Ctrl+Shift+J`, or **Next**, goes from one to the next. The tasks ready to start follow on
one line, not counted, then the coding agents at work.

A row leaves as soon as its reason does: a question once answered, a failure once looked at. A
coding agent that ended its turn leaves once you went to its terminal after its turn ended (a click
in it, a row, `Ctrl+Shift+J`) or typed in it: having looked is the answer. A terminal that merely
kept the keyboard while you were reading another one, or were away, still calls. It stays findable
as **agent ready** (a gray ring and the words) on its tile and in the rail, with no bell nor
notification, until its next turn ends. A permission or a question it asks stays until answered,
even one its subagents ask while it waits for them. An agent whose turn is over while its
background work runs (subagents, monitors) is shown as **in background**, at work, not waiting
for you; background work in a state tcanvas does not know counts as a question. A long
command that finished is not listed, since nothing waits: a bell marks its project. A long list
takes at most 40 % of the rail's height, then scrolls by itself. `Ctrl+Shift+Q` hides it (the count
stays) or shows it again.

![Answering Claude Code from its row of the "Your turn" list, its terminal in view](docs/screenshots/reply.png)

**Reply** answers a coding agent without going to its terminal. It is offered when the agent reports,
through its hooks, that its turn is over and it expects a message. A permission or a choice only leads
to the terminal: `Enter` there would pick the first answer, usually "Yes". The field opens under the
row and brings the terminal in view, so you can read it while you write. While it is open, only a click
on a terminal (or going to one) gives a terminal the keyboard; once it closes, none has it.

The agent's state is checked again just before the text is pasted, and just before `Enter`: if it
asks something or quit meanwhile, or if another agent is there (another pane, a new conversation),
nothing more is typed there and the app says so. A text that was not
sent stays in the field, with the reason. If it was typed in the terminal without its `Enter`, or if
no answer came and it may have arrived, the field says that too, before you send anything again. Each
terminal keeps its draft until it is closed or the app quits; drafts are not saved to disk.

**Limit, with tmux 3.4 to 3.6** (Ubuntu 24.04 has 3.4): write a reply on one line. These versions
cannot tell whether several lines would arrive as one message, so such a reply is refused, and kept.
Up to 3.3 and from 3.7, several lines are sent when the agent takes them as one.

What the app knows is what the agent's hooks say. Only Claude Code and Qwen Code report the tasks they
run in the background: with the others, look at the terminal before you answer.

### Review and merge

![Reviewing a task's branch against main: its commits, the files it changes and their diff, and the Merge button](docs/screenshots/review.png)

**Review** (in the branch menu, on a task in review, or in the "Your turn" list) opens the
Changes panel in **Review branch** mode: the whole branch against its base (the default branch, or
another one), like a merge request: its commits with their messages, every file it changes with its
diff, and a
warning when the base moved on since the branch started. Uncommitted changes of that worktree are
listed apart: they are not part of the branch.

**Merge…** merges the reviewed branch into its base, after a confirmation that says what will
happen. Choose a merge commit, a fast-forward when possible, a squash into one commit (with its
message) or a rebase then fast-forward; the choice is remembered per project.

- The result is **prepared aside**, in a private worktree of the agent; your worktrees are not
  touched while it is built. Only at the end is the base moved to it, in the worktree that has the
  base checked out, by a fast-forward that does all or nothing. The branch's worktree is never
  written.
- On a **conflict**, nothing is applied and the conflicting files are listed; open a terminal in
  the branch's worktree to resolve them (or let the agent do it), then review and merge again.
- **Nothing is pushed.** Commits use your own git identity (the app never makes one up), and git
  hooks run as usual. The merge is refused while a coding agent is working in the base's
  worktree, or when the branch or the base moved since the review.
- A **squash** or a **rebase** leaves the branch with its own commits, which git does not count as
  merged: the cleanup keeps that branch and its worktree, and the app tells you how to remove them
  by hand once you are sure. A rebase is refused when the branch has merge commits, and is checked
  to give the same files as a merge.
- After a merge, the app offers to remove the worktree (through the cleanup window and its own
  checks) and to move the linked task to done.

## Architecture

```
tcanvas.exe (Windows)                         WSL
  card ── ConPTY ── wsl.exe ── sh ── tmux -L tcanvas attach ──┐
  agent_link ── stdin/stdout JSON ── tcanvas-agent ──── tmux list-panes + /proc + git
```

The workspace is organized in **vertical slices**:

```
crates/protocol   app ⇄ agent messages (serde, one JSON line per message)
crates/agent      features/{serve, tmux, status, timing, hooks, agent_hooks, activity, kill, send, changes,
                            worktrees, create, recipe, cleanup, review, merge,
                            tasks, task_cli, task_skill, usage}
crates/app        shell/ (world, event bus, i18n, agent launch, theme, fonts, widgets, version)
                  features/{tiles, terminal_card, projects, spaces, changes, wires, worktrees,
                            tasks, drawer, queue, filters, jump, shortcuts, notifications, agent_link,
                            persistence, settings, updates, usage}
```

Slices never call each other: they read the `World` and emit `Event`s that the `shell`
dispatches to all of them.

The layout (projects and their tiles, terminals, settings) is saved to `%APPDATA%\tcanvas\config\layout.json` (`~/.config/tcanvas/layout.json`
on Linux; atomic writes; an unreadable file
is set aside, never overwritten). Orphaned tmux sessions (`tc_*`) are adopted again automatically.

Useful variables: `TCANVAS_TMUX_SOCKET` (tmux socket, default `tcanvas`), `TCANVAS_CONFIG_DIR`,
`TCANVAS_AGENT` (path of the agent inside WSL; disables the self-installation), `TCANVAS_AGENT_BIN`
(build time: prebuilt agent to embed instead of building it), `TCANVAS_LANG` (`en` or `fr`),
`TCANVAS_NO_UPDATE_CHECK=1` (no update check).

## Development

Keep everything in sync while you work:

```sh
./scripts/deploy.sh              # once: build and install the Windows exe, restart the app
./scripts/deploy.sh --no-start   # same, without restarting the app
./scripts/watch.sh               # continuously: rebuild and restart on every code change
```

`deploy.sh` installs `tcanvas.exe` to `%USERPROFILE%\tcanvas`; on startup the exe updates the
agent in `~/.local/bin`.
If the build fails, the running app is left untouched. Restarting the app costs nothing: the
terminals live in tmux. Tip: run `watch.sh` in a tcanvas terminal itself; it survives the restarts
it triggers.

### Screenshots

The images in this README are rendered by the real app, headless, from
`crates/app/tests/screenshots.rs` (canned terminal output, no tmux needed). After any change that
alters what the UI looks like, regenerate them and commit the PNGs with the change:

```sh
./scripts/screenshots.sh         # writes docs/screenshots/*.png (software Vulkan via Mesa lavapipe)
```

## Tests

```sh
cargo test --workspace          # Linux: unit tests, headless UI, real end-to-end (tmux + PTY + agent)
./scripts/test-windows.sh       # the same suite built for Windows and run on Windows
                                # (real ConPTY + wsl.exe), from WSL
cargo clippy --workspace --all-targets
```

The end-to-end test opens a real terminal, types into it, checks the
"waiting for input" status and the notification, **closes and reopens the app** and checks that it is the same shell, then closes
the terminal. It also links a project to a temporary git repository, checks that a terminal from
the project opens there and that a file written from that terminal shows up in the changes. Other
end-to-end tests start a card with a command, send text to a session, apply a worktree recipe,
start a task in its own worktree, and have the dispatcher's terminal start one from the command
line. They use a throwaway tmux server, throwaway git repositories and
a scratch home, and never touch your sessions, repositories or settings.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Releases and the [changelog](CHANGELOG.md) are generated
from Conventional Commit messages.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise, any
contribution intentionally submitted for inclusion in tcanvas by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or conditions.

The interface font, [Hanken Grotesk](https://github.com/marcologous/hanken-grotesk), is under the
[SIL Open Font License 1.1](crates/app/assets/fonts/OFL.txt).
