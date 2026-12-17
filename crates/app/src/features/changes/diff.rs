//! Reads the text of a `git diff` or `git show` into files and numbered lines. Pure: no egui, and
//! no text can make it panic, even one cut anywhere by the agent's size limit.
//!
//! A hunk is read by counting the lines its `@@ -a,b +c,d @@` announces. Within that count only the
//! first character of a line matters, so a removed `-- comment` (`--- comment` in the diff) or an
//! added `++i` is never taken for a file header.
//!
//! The agent runs git so that paths always carry `a/` and `b/` and are not escaped. Git still quotes
//! a name holding a quote, a backslash or a control character.

/// One row of a file's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// Start of a hunk: its first line in the new file, and the surrounding function when git names it.
    Hunk {
        new_start: u32,
        context: String,
    },
    Context {
        old: u32,
        new: u32,
        text: String,
    },
    Del {
        old: u32,
        text: String,
    },
    Add {
        new: u32,
        text: String,
    },
    /// A line of a merge that resolved conflicts, compared with both sides at once: `sign` is `+`
    /// when one of them did not have it, `-` when the result lost it, else a space. Only the result
    /// has a number.
    Merged {
        new: Option<u32>,
        sign: char,
        text: String,
    },
    /// What git says about the file or the line above, word for word: a missing newline at the end,
    /// a mode change.
    Note(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Deleted,
    Modified,
    Renamed { from: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub status: FileStatus,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    /// What comes before the first file: a commit's sha, author, date and message (not indented),
    /// without the `--stat` block. Empty for a plain diff.
    pub header: String,
    pub files: Vec<FileDiff>,
}

/// What the header of a commit's text says about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    pub author: String,
    /// With the author's address, as git writes it.
    pub author_line: String,
    pub date: String,
    /// How many parents it has. `None`: an older agent does not say.
    pub parents: Option<usize>,
    pub message: String,
}

impl Commit {
    /// The message without its first line, which the list of commits already shows.
    pub fn body(&self) -> &str {
        self.message.split_once('\n').map_or("", |(_, body)| body.trim_matches('\n'))
    }
}

impl Patch {
    /// The commit the text is about (`None`: the diff of files).
    pub fn commit(&self) -> Option<Commit> {
        if !self.header.starts_with("commit ") {
            return None;
        }
        let mut commit = Commit::default();
        let (fields, message) = self.header.split_once("\n\n").unwrap_or((&self.header, ""));
        for line in fields.lines() {
            if let Some(author) = line.strip_prefix("Author: ") {
                commit.author_line = author.to_string();
                commit.author = author.rsplit_once(" <").map_or(author, |(name, _)| name).to_string();
            } else if let Some(date) = line.strip_prefix("Date:") {
                commit.date = date.trim().to_string();
            } else if let Some(parents) = line.strip_prefix("Parents:") {
                commit.parents = Some(parents.split_whitespace().count());
            }
        }
        commit.message = message.trim_matches('\n').to_string();
        Some(commit)
    }
}

impl FileDiff {
    /// A merge that resolved conflicts: compared with several parents.
    pub fn conflicted(&self) -> bool {
        self.lines.iter().any(|l| matches!(l, Line::Merged { .. }))
    }
}

/// One row of a side-by-side diff, as indexes into the lines given to `pairs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pair {
    /// Across both sides: a hunk header, or a note about the whole file.
    Head(usize),
    /// `None`: nothing faces the other side. Context is the same index on both sides.
    Both { left: Option<usize>, right: Option<usize> },
}

/// Notes about the line endings of a file, which no line shows.
pub const TO_LF: &str = "line endings: CRLF to LF";
pub const TO_CRLF: &str = "line endings: LF to CRLF";

/// For each file of `text`, the note its line endings call for: what was removed had others than
/// what was added.
fn endings(text: &str) -> Vec<Option<&'static str>> {
    /// Removed and added lines that end with CRLF, then with LF alone.
    #[derive(Default)]
    struct Seen {
        in_hunk: bool,
        crlf: [bool; 2],
        lf: [bool; 2],
    }
    let mut files: Vec<Seen> = Vec::new();
    for line in text.split_inclusive('\n') {
        if file_start(line).is_some() {
            files.push(Seen::default());
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        let side = match line.as_bytes().first() {
            Some(b'@') => {
                // Not those of a merge, compared with several files at once.
                file.in_hunk = line.starts_with("@@ ");
                continue;
            }
            Some(b'-') => 0,
            Some(b'+') => 1,
            _ => continue,
        };
        if file.in_hunk {
            file.crlf[side] |= line.ends_with("\r\n");
            file.lf[side] |= line.ends_with('\n') && !line.ends_with("\r\n");
        }
    }
    let note = |f: Seen| match (f.crlf, f.lf) {
        ([true, false], [_, true]) => Some(TO_LF),
        ([false, true], [true, _]) => Some(TO_CRLF),
        _ => None,
    };
    files.into_iter().map(note).collect()
}

pub fn parse(text: &str) -> Patch {
    let mut patch = Patch::default();
    let mut lines = text.lines().peekable();
    let mut header: Vec<&str> = Vec::new();
    while let Some(line) = lines.next_if(|l| file_start(l).is_none()) {
        header.push(line);
    }
    patch.header = header_text(&header);

    while let Some(line) = lines.next() {
        if let Some(start) = file_start(line) {
            patch.files.push(FileDiff { path: start.path(), status: FileStatus::Modified, added: 0, removed: 0, binary: false, lines: Vec::new() });
            continue;
        }
        let Some(file) = patch.files.last_mut() else { continue };
        if let Some(hunk) = HunkHead::read(line) {
            read_hunk(file, &hunk, &mut lines);
        } else if line.starts_with("@@@") {
            read_merged_hunk(file, line, &mut lines);
        } else if line.starts_with('\\') || line.starts_with("old mode ") || line.starts_with("new mode ") {
            file.lines.push(Line::Note(note_text(line)));
        } else if let Some((old, new)) = line.strip_prefix("mode ").and_then(|modes| modes.split_once("..")) {
            // A merge: one mode for each parent, then the result's.
            let old = old.split(',').find(|&m| m != new).unwrap_or(new);
            file.lines.extend([Line::Note(format!("old mode {old}")), Line::Note(format!("new mode {new}"))]);
        } else if line.starts_with("new file mode ") {
            file.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode ") {
            file.status = FileStatus::Deleted;
        } else if let Some(from) = line.strip_prefix("rename from ") {
            file.status = FileStatus::Renamed { from: unquote(from) };
        } else if let Some(to) = line.strip_prefix("rename to ") {
            file.path = unquote(to);
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.binary = true;
        }
        // `index`, `similarity index`, `---` and `+++` add nothing: the path is already known.
    }
    for (file, note) in patch.files.iter_mut().zip(endings(text)) {
        if let Some(note) = note {
            file.lines.insert(0, Line::Note(note.into()));
        }
    }
    patch
}

/// The line that opens a file's diff.
enum FileStart<'a> {
    /// `diff --git a/x b/x`: what follows `--git `.
    Plain(&'a str),
    /// `diff --cc x`: a merge, its path without a prefix.
    Merge(&'a str),
}

fn file_start(line: &str) -> Option<FileStart<'_>> {
    let rest = line.strip_prefix("diff --")?;
    rest.strip_prefix("git ").map(FileStart::Plain).or_else(|| rest.strip_prefix("cc ").or_else(|| rest.strip_prefix("combined ")).map(FileStart::Merge))
}

impl FileStart<'_> {
    /// The path both halves name. They only differ for a rename, whose `rename to` line settles it,
    /// and when the text is cut right here: then the most that can be read.
    fn path(&self) -> String {
        let names = match self {
            FileStart::Merge(path) => return unquote(path),
            FileStart::Plain(names) => *names,
        };
        // `a/x b/x`: two halves of the same length around a space.
        let half = names.len() / 2;
        if let (Some(old), Some(new)) = (names.get(..half), names.get(half + 1..))
            && names.as_bytes().get(half) == Some(&b' ')
        {
            let (old, new) = (unquote(old), unquote(new));
            if let (Some(old), Some(new)) = (old.strip_prefix("a/"), new.strip_prefix("b/"))
                && old == new
            {
                return new.to_string();
            }
        }
        let first = names.split_once(" b/").or_else(|| names.split_once(" \"b/")).map_or(names, |(old, _)| old);
        let first = unquote(first);
        first.strip_prefix("a/").unwrap_or(&first).to_string()
    }
}

/// `@@ -old,old_left +new,new_left @@ context`
struct HunkHead<'a> {
    old: u32,
    old_left: u32,
    new: u32,
    new_left: u32,
    context: &'a str,
}

impl<'a> HunkHead<'a> {
    fn read(line: &'a str) -> Option<Self> {
        let (ranges, context) = line.strip_prefix("@@ -")?.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        // A count of one is left out.
        let range = |r: &str| match r.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        };
        let ((old, old_left), (new, new_left)) = (range(old)?, range(new)?);
        Some(Self { old, old_left, new, new_left, context: context.strip_prefix(' ').unwrap_or(context) })
    }
}

/// Reads the lines `head` announces, and no more. Stops early on a line no hunk can hold.
fn read_hunk<'a>(file: &mut FileDiff, head: &HunkHead<'_>, lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>) {
    file.lines.push(Line::Hunk { new_start: head.new, context: head.context.to_string() });
    let (mut old, mut old_left, mut new, mut new_left) = (head.old, head.old_left, head.new, head.new_left);
    while old_left > 0 || new_left > 0 {
        // An empty line is an empty context line: `diff.suppressBlankEmpty` drops its space.
        let Some(line) = lines.next_if(|l| matches!(l.as_bytes().first(), None | Some(b' ' | b'-' | b'+' | b'\\'))) else { return };
        let text = || line.get(1..).unwrap_or_default().to_string();
        let (in_old, in_new) = match line.as_bytes().first() {
            Some(b'\\') => {
                file.lines.push(Line::Note(note_text(line)));
                continue;
            }
            Some(b'-') => {
                file.lines.push(Line::Del { old, text: text() });
                file.removed += 1;
                (1, 0)
            }
            Some(b'+') => {
                file.lines.push(Line::Add { new, text: text() });
                file.added += 1;
                (0, 1)
            }
            _ => {
                file.lines.push(Line::Context { old, new, text: text() });
                (1, 1)
            }
        };
        (old, old_left) = (old.saturating_add(in_old), old_left.saturating_sub(in_old));
        (new, new_left) = (new.saturating_add(in_new), new_left.saturating_sub(in_new));
    }
}

/// A hunk of a merge: `@@@ -1,2 -1,3 +1,4 @@@ context`, then lines that start with one sign for each
/// parent. No other line of a patch starts so before the next hunk or file.
fn read_merged_hunk<'a>(file: &mut FileDiff, head: &str, lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>) {
    let parents = head.bytes().take_while(|&b| b == b'@').count() - 1;
    let start = head.split(' ').find_map(|part| part.strip_prefix('+')).and_then(|range| range.split(',').next()?.parse().ok());
    let mut new: u32 = start.unwrap_or(0);
    let context = head.trim_start_matches('@').split_once("@@@").map_or("", |(_, rest)| rest.trim_start_matches('@').trim_start());
    file.lines.push(Line::Hunk { new_start: new, context: context.to_string() });
    let signs = |l: &str| l.len().min(parents) == l.bytes().take(parents).filter(|b| b" +-".contains(b)).count();
    while let Some(line) = lines.next_if(|l| l.starts_with('\\') || signs(l)) {
        if line.starts_with('\\') {
            file.lines.push(Line::Note(note_text(line)));
            continue;
        }
        let (signs, text) = line.split_at(line.len().min(parents));
        let sign = ['-', '+'].into_iter().find(|&s| signs.contains(s)).unwrap_or(' ');
        file.lines.push(Line::Merged { new: (sign != '-').then_some(new), sign, text: text.to_string() });
        new = new.saturating_add(u32::from(sign != '-'));
    }
}

/// `\ No newline at end of file`, without its backslash.
fn note_text(line: &str) -> String {
    line.strip_prefix("\\ ").unwrap_or(line).to_string()
}

/// The message loses the four spaces the agent's format gives it. The `--stat` block starts at `---`
/// (not printed for a merge) or at its first file, indented by a single space.
fn header_text(lines: &[&str]) -> String {
    let stat = |l: &&str| *l == "---" || (l.starts_with(' ') && !l.starts_with("    "));
    let end = lines.iter().position(stat).unwrap_or(lines.len());
    let text: Vec<&str> = lines[..end].iter().map(|l| l.strip_prefix("    ").unwrap_or(l)).collect();
    text.join("\n").trim_end().to_string()
}

/// A name as git prints it: in quotes with C escapes when it holds a quote, a backslash or a
/// control character, as it is otherwise.
fn unquote(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else { return name.to_string() };
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(d @ b'0'..=b'7') => {
                let mut code = u32::from(d - b'0');
                for _ in 0..2 {
                    let Some(d) = bytes.next_if(|d| matches!(d, b'0'..=b'7')) else { break };
                    code = code * 8 + u32::from(d - b'0');
                }
                out.push(code as u8);
            }
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'r') => out.push(b'\r'),
            Some(b'a') => out.push(0x07),
            Some(b'b') => out.push(0x08),
            Some(b'f') => out.push(0x0c),
            Some(b'v') => out.push(0x0b),
            Some(other) => out.push(other),
            None => out.push(b'\\'),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where a line goes in a side-by-side diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Removed,
    Added,
    Kept,
    /// About the line above.
    Note,
    /// Across both sides.
    Head,
}

impl From<&Line> for Part {
    fn from(line: &Line) -> Self {
        match line {
            Line::Del { .. } | Line::Merged { sign: '-', .. } => Part::Removed,
            Line::Add { .. } | Line::Merged { sign: '+', .. } => Part::Added,
            Line::Context { .. } | Line::Merged { .. } => Part::Kept,
            Line::Note(_) => Part::Note,
            Line::Hunk { .. } => Part::Head,
        }
    }
}

/// The rows of a side-by-side diff: each run of removed lines faces the added lines that follow it.
/// Every line appears, in order on its side. A note stays under the line it is about, on its side.
/// `T`: a `Line`, or the row made from it.
pub fn pairs<T>(lines: &[T]) -> Vec<Pair>
where
    for<'a> Part: From<&'a T>,
{
    let mut out = Vec::with_capacity(lines.len());
    let (mut left, mut right): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    for (i, line) in lines.iter().enumerate() {
        match Part::from(line) {
            Part::Removed => {
                // Removed lines come first in a run: this one starts another.
                if !right.is_empty() {
                    face(&mut out, &mut left, &mut right);
                }
                left.push(i);
            }
            Part::Added => right.push(i),
            Part::Note if !right.is_empty() => right.push(i),
            Part::Note if !left.is_empty() => left.push(i),
            Part::Kept => {
                face(&mut out, &mut left, &mut right);
                out.push(Pair::Both { left: Some(i), right: Some(i) });
            }
            Part::Note if matches!(out.last(), Some(Pair::Both { .. })) => out.push(Pair::Both { left: Some(i), right: Some(i) }),
            Part::Head | Part::Note => {
                face(&mut out, &mut left, &mut right);
                out.push(Pair::Head(i));
            }
        }
    }
    face(&mut out, &mut left, &mut right);
    out
}

/// Ends a run: its lines face each other from the top, the longer side ends alone.
fn face(out: &mut Vec<Pair>, left: &mut Vec<usize>, right: &mut Vec<usize>) {
    out.extend((0..left.len().max(right.len())).map(|i| Pair::Both { left: left.get(i).copied(), right: right.get(i).copied() }));
    left.clear();
    right.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hunk(new_start: u32, context: &str) -> Line {
        Line::Hunk { new_start, context: context.into() }
    }
    fn ctx(old: u32, new: u32, text: &str) -> Line {
        Line::Context { old, new, text: text.into() }
    }
    fn del(old: u32, text: &str) -> Line {
        Line::Del { old, text: text.into() }
    }
    fn add(new: u32, text: &str) -> Line {
        Line::Add { new, text: text.into() }
    }
    fn note(text: &str) -> Line {
        Line::Note(text.into())
    }

    /// The only file of `text`.
    fn one(text: &str) -> FileDiff {
        let mut patch = parse(text);
        assert_eq!(patch.files.len(), 1, "{patch:#?}");
        patch.files.remove(0)
    }

    const TWO_HUNKS: &str = "\
diff --git a/src/cart.rs b/src/cart.rs
index 1111111..2222222 100644
--- a/src/cart.rs
+++ b/src/cart.rs
@@ -3,3 +3,4 @@ use std::fmt;
 one
-two
+TWO
+more
 three
@@ -20,2 +21 @@ fn total(&self) -> u32 {
 twenty
-gone
";

    #[test]
    fn two_hunks_are_numbered_on_both_sides() {
        let f = one(TWO_HUNKS);
        assert_eq!((f.path.as_str(), &f.status, f.added, f.removed, f.binary), ("src/cart.rs", &FileStatus::Modified, 2, 2, false));
        let expected = vec![
            hunk(3, "use std::fmt;"),
            ctx(3, 3, "one"),
            del(4, "two"),
            add(4, "TWO"),
            add(5, "more"),
            ctx(5, 6, "three"),
            hunk(21, "fn total(&self) -> u32 {"),
            ctx(20, 21, "twenty"),
            del(21, "gone"),
        ];
        assert_eq!(f.lines, expected);
        assert_eq!(parse(TWO_HUNKS).header, "");
    }

    #[test]
    fn an_added_file() {
        let f = one("diff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0000000..1111111\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!((f.path.as_str(), &f.status, f.added, f.removed), ("new.txt", &FileStatus::Added, 2, 0));
        assert_eq!(f.lines, vec![hunk(1, ""), add(1, "a"), add(2, "b")]);
        // An empty one has no hunk.
        let f = one("diff --git a/empty b/empty\nnew file mode 100644\nindex 0000000..e69de29\n");
        assert_eq!((f.path.as_str(), &f.status, f.lines.len()), ("empty", &FileStatus::Added, 0));
    }

    #[test]
    fn a_deleted_file() {
        let f = one("diff --git a/old.txt b/old.txt\ndeleted file mode 100644\nindex 1111111..0000000\n--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n");
        assert_eq!((f.path.as_str(), &f.status, f.added, f.removed), ("old.txt", &FileStatus::Deleted, 0, 1));
        assert_eq!(f.lines, vec![hunk(0, ""), del(1, "a")]);
    }

    #[test]
    fn a_renamed_file_with_and_without_changes() {
        let same = "diff --git a/a b.txt b/docs/c.txt\nsimilarity index 100%\nrename from a b.txt\nrename to docs/c.txt\n";
        let f = one(same);
        assert_eq!((f.path.as_str(), &f.status, f.lines.len()), ("docs/c.txt", &FileStatus::Renamed { from: "a b.txt".into() }, 0));
        let f = one("diff --git a/a.txt b/c.txt\nsimilarity index 80%\nrename from a.txt\nrename to c.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/c.txt\n@@ -1 +1 @@\n-x\n+y\n");
        assert_eq!((f.path.as_str(), &f.status, f.added, f.removed), ("c.txt", &FileStatus::Renamed { from: "a.txt".into() }, 1, 1));
    }

    #[test]
    fn a_binary_file_then_another_file() {
        let p = parse(&format!("diff --git a/my logo.png b/my logo.png\nindex 1..2 100644\nBinary files a/my logo.png and b/my logo.png differ\n{TWO_HUNKS}"));
        assert_eq!((p.files[0].path.as_str(), p.files[0].binary, p.files[0].lines.len()), ("my logo.png", true, 0));
        assert_eq!((p.files[1].path.as_str(), p.files[1].binary, p.files.len()), ("src/cart.rs", false, 2));
    }

    #[test]
    fn a_mode_change_only() {
        let f = one("diff --git a/run me.sh b/run me.sh\nold mode 100644\nnew mode 100755\n");
        assert_eq!((f.path.as_str(), &f.status), ("run me.sh", &FileStatus::Modified));
        assert_eq!(f.lines, vec![note("old mode 100644"), note("new mode 100755")]);
    }

    #[test]
    fn no_newline_at_end_of_file_is_a_note_and_is_not_counted() {
        let f = one("diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1 +1,2 @@\n-x\n\\ No newline at end of file\n+x\n+y\n\\ No newline at end of file\n");
        let n = note("No newline at end of file");
        assert_eq!(f.lines, vec![hunk(1, ""), del(1, "x"), n.clone(), add(1, "x"), add(2, "y"), n]);
    }

    /// Review focus: such lines look like the `---` and `+++` of a file header.
    #[test]
    fn a_removed_sql_comment_and_an_added_increment_are_lines() {
        let f = one("diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n@@ -1,3 +1,3 @@\n--- a/note\n+++ b/i;\n---\n+++i\n diff --git a/x b/x\n");
        assert_eq!((f.path.as_str(), f.added, f.removed), ("q.sql", 2, 2));
        assert_eq!(f.lines, vec![hunk(1, ""), del(1, "-- a/note"), add(1, "++ b/i;"), del(2, "--"), add(2, "++i"), ctx(3, 3, "diff --git a/x b/x")]);
    }

    #[test]
    fn crlf_lines_lose_their_carriage_return() {
        let f = one("diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1,3 +1,3 @@\n one\r\n-two\r\n+TWO\r\n \r\n");
        assert_eq!(f.lines, vec![hunk(1, ""), ctx(1, 1, "one"), del(2, "two"), add(2, "TWO"), ctx(3, 3, "")]);
    }

    /// `diff.suppressBlankEmpty` drops the space of an empty context line.
    #[test]
    fn an_empty_line_in_a_hunk_is_context() {
        let f = one("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,3 +1,2 @@\n one\n\n-three\n");
        assert_eq!(f.lines, vec![hunk(1, ""), ctx(1, 1, "one"), ctx(2, 2, ""), del(3, "three")]);
    }

    #[test]
    fn paths_with_spaces_accents_and_quotes() {
        // Git ends the `---` and `+++` of a name with a space by a tab.
        let name = "notes/\u{e9}t\u{e9} 1 b/x.txt";
        let f = one(&format!("diff --git a/{name} b/{name}\nindex 1..2 100644\n--- a/{name}\t\n+++ b/{name}\t\n@@ -1 +1 @@\n-x\n+y\n"));
        assert_eq!((f.path.as_str(), f.added, f.removed), (name, 1, 1));
        let f = one("diff --git \"a/q\\\"\\303\\251\\t\\\\.txt\" \"b/q\\\"\\303\\251\\t\\\\.txt\"\nold mode 100644\nnew mode 100755\n");
        assert_eq!(f.path, "q\"\u{e9}\t\\.txt");
        let f = one("diff --git a/plain.txt \"b/a\\\"b.txt\"\nsimilarity index 100%\nrename from plain.txt\nrename to \"a\\\"b.txt\"\n");
        assert_eq!((f.path.as_str(), &f.status), ("a\"b.txt", &FileStatus::Renamed { from: "plain.txt".into() }));
    }

    const HEADER: &str = "commit 1234567\nAuthor: Me <me@example.com>\nDate:   2026-01-02 03:04\n\n";

    #[test]
    fn a_commit_says_its_author_date_parents_and_whole_message() {
        let text = "commit 1234567\nParents: aaa bbb\nAuthor: Robin <Lee> <me@example.com>\nDate:   2026-01-02 03:04\n\n    Subject\n    \n    Author: not this one\n\n    end\n\n";
        let c = parse(text).commit().unwrap();
        assert_eq!((c.author.as_str(), c.author_line.as_str(), c.date.as_str(), c.parents), ("Robin <Lee>", "Robin <Lee> <me@example.com>", "2026-01-02 03:04", Some(2)));
        assert_eq!((c.message.as_str(), c.body()), ("Subject\n\nAuthor: not this one\n\nend", "Author: not this one\n\nend"));
        // The first commit has no parent; an older agent does not say; a message may be empty.
        assert_eq!(parse("commit 1\nParents: \nAuthor: a <b>\n\n    S\n").commit().unwrap().parents, Some(0));
        let old = parse(&format!("{HEADER}    S\n")).commit().unwrap();
        assert_eq!((old.parents, old.message.as_str(), old.body()), (None, "S", ""));
        assert_eq!(parse(HEADER).commit().unwrap().message, "");
        // Cut anywhere: no panic. A plain diff is not a commit.
        (0..text.len()).for_each(|cut| drop(parse(&text[..cut]).commit()));
        assert_eq!(parse(TWO_HUNKS).commit(), None);
    }

    #[test]
    fn a_conflicted_merge_is_numbered_by_its_result() {
        let text = format!(
            "{HEADER}    Merge branch 'feat'\n\n\n m | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\n\ndiff --cc src/m.rs\nindex 1,2..3\n--- a/src/m.rs\n+++ b/src/m.rs\n@@@ -1,1 -1,1 +1,1 @@@ fn x()\n- M\n -S\n++R\n@@@ -9,1 -9,1 +9,1 @@@\n--M\n++R\n"
        );
        let f = one(&text);
        assert_eq!((f.path.as_str(), f.added, f.removed), ("src/m.rs", 0, 0));
        let merged = |new: Option<u32>, sign: char, text: &str| Line::Merged { new, sign, text: text.into() };
        assert_eq!(f.lines, vec![hunk(1, "fn x()"), merged(None, '-', "M"), merged(None, '-', "S"), merged(Some(1), '+', "R"), hunk(9, ""), merged(None, '-', "M"), merged(Some(9), '+', "R")]);
        assert_eq!(pairs(&f.lines).len(), 5, "what was removed faces what replaced it");
        // Three parents, context, an empty line, a missing newline, then another file.
        let three = parse("diff --cc a\n@@@@ -1,2 -1,2 -1,2 +4,4 @@@@\n   same\n\n++ new\n  -old\n\\ No newline at end of file\ndiff --cc b\n@@@ -1 -1 +1 @@@\n++x\n");
        assert_eq!(
            three.files[0].lines,
            vec![hunk(4, ""), merged(Some(4), ' ', "same"), merged(Some(5), ' ', ""), merged(Some(6), '+', "new"), merged(None, '-', "old"), note("No newline at end of file")]
        );
        assert_eq!((three.files.len(), three.files[1].path.as_str(), three.files[1].lines.len()), (2, "b", 2));
        (0..text.len()).for_each(|cut| drop(parse(&text[..cut])));
        assert!(f.conflicted() && !one(TWO_HUNKS).conflicted());
        assert!(parse(&text).header.ends_with("\n\nMerge branch 'feat'"));
    }

    #[test]
    fn a_clean_merge_is_a_header_without_files() {
        let p = parse(&format!("{HEADER}    Merge branch 'feat'\n\n\n c | 1 +\n 1 file changed, 1 insertion(+)\n"));
        assert_eq!((p.header, p.files), (format!("{HEADER}Merge branch 'feat'"), vec![]));
    }

    #[test]
    fn a_message_keeps_its_shape_and_never_opens_a_file() {
        let message = "    Subject\n    \n    diff --git a/x b/x\n    ---\n     indented\n        code\n";
        let p = parse(&format!("{HEADER}{message}\n---\n src/cart.rs | 4 ++--\n 1 file changed, 2 insertions(+), 2 deletions(-)\n\n{TWO_HUNKS}"));
        assert_eq!(p.header, format!("{HEADER}Subject\n\ndiff --git a/x b/x\n---\n indented\n    code"));
        assert_eq!(p.files, parse(TWO_HUNKS).files);
    }

    #[test]
    fn a_text_cut_in_a_hunk_keeps_right_numbers() {
        let f = one(&TWO_HUNKS[..TWO_HUNKS.find("ore\n three").unwrap()]);
        assert_eq!(f.lines, vec![hunk(3, "use std::fmt;"), ctx(3, 3, "one"), del(4, "two"), add(4, "TWO"), add(5, "m")]);
        assert_eq!((f.added, f.removed), (2, 1));
    }

    #[test]
    fn a_text_cut_in_a_file_header_keeps_the_path() {
        assert_eq!(one("diff --git a/src/cart.rs b/src/ca").path, "src/cart.rs");
        assert_eq!(one("diff --git a/src/cart.rs b/src/cart.rs\nindex 11\n--- a/sr").path, "src/cart.rs");
        assert_eq!(one("diff --git a/src/ca").path, "src/ca");
        assert!(one("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1").lines.is_empty());
    }

    /// Cut at every byte: no panic, and the lines read are those of the whole text (the last one may
    /// be shorter).
    #[test]
    fn a_text_cut_anywhere_gives_the_start_of_the_whole() {
        let text =
            format!("{HEADER}    \u{c9}t\u{e9}\n\n---\n x | 1 +\n\n{TWO_HUNKS}diff --git a/\u{e9} b/z\nsimilarity index 100%\nrename from \u{e9}\nrename to z\ndiff --cc m\n@@@ -1 -1 +1 @@@\n++x\n");
        let whole = parse(&text);
        for cut in (0..text.len()).filter(|&i| text.is_char_boundary(i)) {
            let part = parse(&text[..cut]);
            assert!(part.files.len() <= whole.files.len());
            for (p, w) in part.files.iter().zip(&whole.files) {
                let sure = p.lines.len().saturating_sub(1);
                assert_eq!(p.lines[..sure], w.lines[..sure], "cut at {cut}");
            }
        }
    }

    #[test]
    fn nothing_and_nonsense() {
        assert_eq!(parse(""), Patch::default());
        assert_eq!(parse("just a text\n"), Patch { header: "just a text".into(), files: vec![] });
        // A hunk that announces more than it holds ends where the next file starts.
        let p = parse("diff --git a/a b/a\n@@ -4294967295,9 +1,9 @@\n x\n x\ndiff --git a/b b/b\n@@ -x +y @@\n@@ -1 +1 @@\n-a\n+b\n");
        assert_eq!(p.files.iter().map(|f| (f.path.as_str(), f.lines.len())).collect::<Vec<_>>(), vec![("a", 3), ("b", 3)]);
    }

    /// `cargo test --release -p tcanvas --lib parse_is_fast_enough -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn parse_is_fast_enough() {
        let mut text = String::new();
        for n in 0.. {
            if text.len() >= 512 * 1024 {
                break;
            }
            text.push_str(&TWO_HUNKS.replace("cart", &format!("cart{n}")));
        }
        text.truncate(512 * 1024);
        let start = std::time::Instant::now();
        let patch = parse(&text);
        let took = start.elapsed();
        println!("{} bytes, {} files, {} lines: {took:?}", text.len(), patch.files.len(), patch.files.iter().map(|f| f.lines.len()).sum::<usize>());
        assert!(took < std::time::Duration::from_millis(50), "{took:?}");
    }

    fn both(left: impl Into<Option<usize>>, right: impl Into<Option<usize>>) -> Pair {
        Pair::Both { left: left.into(), right: right.into() }
    }

    #[test]
    fn removed_then_added_lines_face_each_other() {
        assert_eq!(pairs(&[hunk(1, ""), del(1, "a"), del(2, "b"), add(1, "A"), add(2, "B")]), vec![Pair::Head(0), both(1, 3), both(2, 4)]);
    }

    #[test]
    fn the_longer_side_faces_blanks() {
        assert_eq!(pairs(&[del(1, "a"), del(2, "b"), add(1, "A")]), vec![both(0, 2), both(1, None)]);
        assert_eq!(pairs(&[del(1, "a"), add(1, "A"), add(2, "B")]), vec![both(0, 1), both(None, 2)]);
    }

    #[test]
    fn context_is_on_both_sides() {
        assert_eq!(pairs(&[del(1, "a"), ctx(2, 1, "x"), add(2, "B")]), vec![both(0, None), both(1, 1), both(None, 2)]);
    }

    #[test]
    fn a_hunk_head_ends_a_run() {
        assert_eq!(pairs(&[del(1, "a"), hunk(9, ""), add(9, "B")]), vec![both(0, None), Pair::Head(1), both(None, 2)]);
    }

    #[test]
    fn added_file_has_an_empty_left() {
        assert_eq!(pairs(&[hunk(1, ""), add(1, "a"), add(2, "b")]), vec![Pair::Head(0), both(None, 1), both(None, 2)]);
    }

    #[test]
    fn a_note_stays_under_its_line() {
        let n = || note("No newline at end of file");
        assert_eq!(pairs(&[del(1, "a"), n(), add(1, "a"), add(2, "b"), n()]), vec![both(0, 2), both(1, 3), both(None, 4)]);
        assert_eq!(pairs(&[ctx(1, 1, "a"), n()]), vec![both(0, 0), both(1, 1)]);
        assert_eq!(pairs(&[note("old mode 100644"), hunk(1, ""), add(1, "a")]), vec![Pair::Head(0), Pair::Head(1), both(None, 2)]);
        assert_eq!(pairs::<Line>(&[]), vec![]);
    }
}
