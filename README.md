# New interface: mockups

Reference images for the issues labeled `area: interface` (tracking issue #79). Made-up projects
and content. Window of 1440 x 900 points. They show the target once every step is merged; where an
issue and an image differ, the issue wins.

| Image | Shows | Issues |
|---|---|---|
| ![](1-workspace.png) | Rail with the queue and the projects, header, status bar | #71 #72 #73 #74 #75 |
| ![](2-rail-collapsed.png) | Collapsed rail | #72 #73 |
| ![](3-branch-menu.png) | Branch menu with the worktrees | #74 |
| ![](4-terminal-menu.png) | Menu of the + Terminal button | #74 |
| ![](5-drawer-unified.png) | Drawer, uncommitted files, unified diff | #75 #76 |
| ![](6-drawer-commit.png) | Drawer, files of a commit | #76 |
| ![](7-drawer-side-by-side.png) | Drawer, side by side | #77 |
| ![](8-drawer-tasks.png) | Drawer, tasks | #75 |
| ![](9-queue-reply.png) | Reply open in the queue | #78 |

## Measures (points)

| Element | Size |
|---|---|
| Rail | 288 wide, 56 collapsed; rows 27 high (projects), 25 (terminals), 28 (queue); 10 side padding, 8 inside a row |
| Header | 52 high; project name 18 semibold |
| Status bar | 44 high; buttons 30 high |
| Drawer | list 344 wide; file rows 27 high, commit rows 29; diff header 46; diff lines 19 |
| Corners | 7 (rows, buttons), 9 (cards, menus), 12 (dialogs) |
| Text | 14 base, 13 secondary, 12 file details, 15 section titles |
| Project mark | 10 x 10 square, corner 3. Status marks: 9 (8 under a project) |
| Minimap | 206 x 116, 16 from the canvas corner |

## Colors

| Use | Value |
|---|---|
| Canvas, fields | `#14171D` |
| Rail, header, status bar, drawer, menus | `#1B1F27` |
| Selected or hovered row | `#29303C` |
| Lines | `#323A48` |
| Terminal background, its title bar | `#0F1217`, `#20252F` |
| Text, secondary text | `#E6EAF1`, `#A0AABB` |
| Accent and focus, text on it | `#8AABFF`, `#0D1322` |
| Waiting (and nothing else) | `#F5B14C` |
| Running, idle, failed | `#6CC79A`, `#8E9AAD`, `#F58585` |
| Diff added: text, background | `#7FD6A3`, `#173524` |
| Diff removed: text, background | `#FF9A93`, `#3F1F24` |

Interface font: Hanken Grotesk. The mockups draw terminals and diffs with another monospace font;
the app keeps its own.
