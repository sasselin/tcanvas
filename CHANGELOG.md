# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.1](https://github.com/sasselin/tcanvas/compare/v0.2.0...v0.2.1) - 2026-12-28

### Added

- Show a whole commit, or one of its files ([#121](https://github.com/sasselin/tcanvas/pull/121))
- Add a repository to a project without relinking its folder ([#120](https://github.com/sasselin/tcanvas/pull/120))
- Follow every repository of a project's folder ([#119](https://github.com/sasselin/tcanvas/pull/119))
- Tokens and cost in the activity view, today from local midnight ([#116](https://github.com/sasselin/tcanvas/pull/116))
- Show the model, tokens and cost of each terminal and project ([#111](https://github.com/sasselin/tcanvas/pull/111))
- Activity view, a live graph of every coding agent of every project ([#113](https://github.com/sasselin/tcanvas/pull/113))
- *(agent)* Record the coding agents' activity and send it while the app watches ([#112](https://github.com/sasselin/tcanvas/pull/112))
- Quieter waiting for you: settle looked-at turns, show background agents as working ([#109](https://github.com/sasselin/tcanvas/pull/109))
- Choose the language of the interface in the settings ([#100](https://github.com/sasselin/tcanvas/pull/100))

### Fixed

- *(activity)* Name subagents by their task and center the active projects ([#115](https://github.com/sasselin/tcanvas/pull/115))
- Never lose an unreadable layout nor the settings read from it ([#105](https://github.com/sasselin/tcanvas/pull/105))
- Keep the chosen language when the layout cannot be read ([#104](https://github.com/sasselin/tcanvas/pull/104))

## [0.2.0](https://github.com/sasselin/tcanvas/compare/v0.1.12...v0.2.0) - 2026-12-18

### Added

- [**breaking**] Show the terminals as tiles instead of a canvas ([#97](https://github.com/sasselin/tcanvas/pull/97))

## [0.1.12](https://github.com/sasselin/tcanvas/compare/v0.1.11...v0.1.12) - 2026-12-17

### Added

- Reply to a coding agent from the queue ([#93](https://github.com/sasselin/tcanvas/pull/93))
- Show diffs side by side ([#92](https://github.com/sasselin/tcanvas/pull/92))
- Show line numbers in diffs and the files of each commit ([#91](https://github.com/sasselin/tcanvas/pull/91))
- Put changes and tasks in a drawer above a status bar ([#89](https://github.com/sasselin/tcanvas/pull/89))
- Gather the open project's actions in one header ([#87](https://github.com/sasselin/tcanvas/pull/87))
- Show what waits for you at the top of the rail ([#86](https://github.com/sasselin/tcanvas/pull/86))
- List every project in a collapsible rail on the left ([#85](https://github.com/sasselin/tcanvas/pull/85))
- Tell a coding agent that expects a message from one that asks a question ([#84](https://github.com/sasselin/tcanvas/pull/84))
- Give the interface its own font, icons and a clearer palette ([#82](https://github.com/sasselin/tcanvas/pull/82))

### Fixed

- Say project everywhere instead of group ([#94](https://github.com/sasselin/tcanvas/pull/94))
- Keep terminal names on one line in the branch menu ([#88](https://github.com/sasselin/tcanvas/pull/88))
- Keep the user's git settings out of the diffs ([#81](https://github.com/sasselin/tcanvas/pull/81))
- *(agent)* Send several lines as one text to a scrolled up terminal ([#95](https://github.com/sasselin/tcanvas/pull/95))
- Keep the user's last prompt in the title bar when subagents report ([#90](https://github.com/sasselin/tcanvas/pull/90))

## [0.1.11](https://github.com/sasselin/tcanvas/compare/v0.1.10...v0.1.11) - 2026-12-17

### Added

- Merge a reviewed branch from the app ([#55](https://github.com/sasselin/tcanvas/pull/55))
- Review a branch against its base in the Changes panel ([#54](https://github.com/sasselin/tcanvas/pull/54))
- Add a "Your turn" queue across projects ([#53](https://github.com/sasselin/tcanvas/pull/53))
- Start a task in its own worktree with a coding agent ([#52](https://github.com/sasselin/tcanvas/pull/52))
- Let coding agents read and write tasks ([#51](https://github.com/sasselin/tcanvas/pull/51))

### Fixed

- Keep a group's label visible when a strip or panel appears ([#56](https://github.com/sasselin/tcanvas/pull/56))

## [0.1.10](https://github.com/sasselin/tcanvas/compare/v0.1.9...v0.1.10) - 2026-12-17

### Added

- Resize the Changes panel's list and diff, and wrap long diff lines ([#70](https://github.com/sasselin/tcanvas/pull/70))
- Link projects from inside a project and remove the "All" view ([#68](https://github.com/sasselin/tcanvas/pull/68))
- Make the whole canvas the only view of an open group ([#66](https://github.com/sasselin/tcanvas/pull/66))
- Remove the stalled status ([#64](https://github.com/sasselin/tcanvas/pull/64))

## [0.1.9](https://github.com/sasselin/tcanvas/compare/v0.1.8...v0.1.9) - 2026-12-11

### Added

- Show a worktree's changes when it is clicked in the strip ([#61](https://github.com/sasselin/tcanvas/pull/61))
- Add a tasks panel per project ([#50](https://github.com/sasselin/tcanvas/pull/50))
- Set up a new worktree from a recipe in the repository ([#48](https://github.com/sasselin/tcanvas/pull/48))
- Create a worktree from a group ([#47](https://github.com/sasselin/tcanvas/pull/47))
- Send text to a session from the app ([#46](https://github.com/sasselin/tcanvas/pull/46))
- Start a card with a command ([#45](https://github.com/sasselin/tcanvas/pull/45))
- Clean up merged worktrees and branches ([#42](https://github.com/sasselin/tcanvas/pull/42))
- Show a repository's worktrees and the branch of each card ([#36](https://github.com/sasselin/tcanvas/pull/36))
- Show the coding agent's last prompt on its card ([#34](https://github.com/sasselin/tcanvas/pull/34))

### Fixed

- *(agent)* Keep exit codes and durations right when the wall clock steps ([#43](https://github.com/sasselin/tcanvas/pull/43))

## [0.1.8](https://github.com/sasselin/tcanvas/compare/v0.1.7...v0.1.8) - 2026-11-12

### Fixed

- *(agent)* Survive wall clock steps and same-second output ([#37](https://github.com/sasselin/tcanvas/pull/37))

## [0.1.7](https://github.com/sasselin/tcanvas/compare/v0.1.6...v0.1.7) - 2026-11-08

### Added

- Show every version's changes from the version label

## [0.1.6](https://github.com/sasselin/tcanvas/compare/v0.1.5...v0.1.6) - 2026-11-08

### Fixed

- Keep group chips from running under the toolbar's right-hand widgets

## [0.1.5](https://github.com/sasselin/tcanvas/compare/v0.1.4...v0.1.5) - 2026-11-08

### Added

- Paste clipboard images into terminals as the path of a saved PNG

## [0.1.4](https://github.com/sasselin/tcanvas/compare/v0.1.3...v0.1.4) - 2026-11-07

### Fixed

- Stop alerting on the terminal the user is looking at

## [0.1.3](https://github.com/sasselin/tcanvas/compare/v0.1.2...v0.1.3) - 2026-11-07

### Added

- List every shortcut and mouse gesture in a Keyboard shortcuts window
- Show coding agents waiting for input through their hooks
- Check for updates on demand from the What's new dialog
- Sort group chips by name from their right-click menu
- Reorder group chips in the top bar by dragging them

### Other

- Animated demo, badges and an up-to-date README

## [0.1.2](https://github.com/sasselin/tcanvas/compare/v0.1.1...v0.1.2) - 2026-11-06

### Added

- Update the app from the toolbar, with release notes before and after

## [0.1.1](https://github.com/sasselin/tcanvas/compare/v0.1.0...v0.1.1) - 2026-11-06

### Added

- Show commits since the last release in development builds
- Show the running version in the toolbar and window title

## [0.1.0](https://github.com/sasselin/tcanvas/releases/tag/v0.1.0) - 2026-11-06

First public release.

### Added

- Infinite canvas of terminals: pan, zoom, minimap, camera flights, readable previews when zoomed out
- Every card is a tmux session: close the app and the terminals keep running
- Projects as spaces (`Ctrl+Shift+1`...`9`), groups that fit their terminals, a "free grid" option
- Groups linked to a folder: new terminals open there, live changed files, diffs and recent commits
- Terminal statuses (stalled, waiting for input, failed, finished) with notifications
- Status and text filters, "go to" palette (`Ctrl+Shift+P`)
- Wires between related groups, linked groups shown in a row under the label
- Clipboard like Windows Terminal, bash and zsh hooks installed from the status bar
- English and French interface, following the system language
- Windows: installer (per-user, Start menu, uninstaller), portable exe with the Linux agent embedded
- Native Linux app: archive with `install.sh`, desktop notifications
