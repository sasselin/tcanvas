//! Reads what was appended to a file since the last read, whole lines only: a line still being
//! written waits for the next read, a file that got shorter (or was replaced) is read again from
//! its start, and a line longer than the read budget is skipped rather than kept in memory.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Tail {
    pub path: PathBuf,
    offset: u64,
    /// The file's inode at the last read: another one is read from its start.
    inode: Option<u64>,
    /// Inside a line too long to keep: its bytes are dropped up to its end.
    skipping: bool,
}

/// What a read did.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Progress {
    /// The file was read again from its start: what was read from it before is to be forgotten.
    pub restarted: bool,
    /// Bytes read.
    pub bytes: usize,
    /// More is there than `budget` allowed: read again soon.
    pub more: bool,
}

impl Tail {
    pub fn new(path: impl Into<PathBuf>) -> Tail {
        Tail { path: path.into(), offset: 0, inode: None, skipping: false }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Calls `line` for each whole line appended since the last read (without its newline), at
    /// most `budget` bytes of the file this time. Only regular files are read (never a pipe or a
    /// device that would block or never end).
    pub fn read(&mut self, budget: usize, mut line: impl FnMut(&[u8])) -> io::Result<Progress> {
        // Opened without waiting (a pipe put there meanwhile never blocks), then checked on the handle.
        let mut file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&self.path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
        }
        let mut progress = Progress::default();
        if self.inode.is_some_and(|i| i != meta.ino()) || meta.len() < self.offset {
            self.offset = 0;
            self.skipping = false;
            progress.restarted = true;
        }
        self.inode = Some(meta.ino());
        if meta.len() == self.offset {
            return Ok(progress);
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let want = (meta.len() - self.offset).min(budget as u64) as usize;
        let mut buf = Vec::with_capacity(want);
        file.take(want as u64).read_to_end(&mut buf)?;
        let mut consumed = 0;
        while let Some(end) = buf[consumed..].iter().position(|&b| b == b'\n') {
            let text = &buf[consumed..consumed + end];
            if !std::mem::take(&mut self.skipping) {
                line(text);
            }
            consumed += end + 1;
        }
        // No end of line in a whole budget: that line is too long to keep.
        if self.skipping || (consumed == 0 && buf.len() >= budget) {
            self.skipping = true;
            consumed = buf.len();
        }
        self.offset += consumed as u64;
        progress.bytes = buf.len();
        progress.more = self.offset < meta.len() && consumed > 0;
        Ok(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tcanvas-tail-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("t.jsonl")
    }

    fn lines(tail: &mut Tail, budget: usize) -> (Vec<String>, Progress) {
        let mut out = Vec::new();
        let p = tail.read(budget, |l| out.push(String::from_utf8_lossy(l).into_owned())).unwrap();
        (out, p)
    }

    #[test]
    fn only_whole_new_lines_are_read() {
        let path = temp("whole");
        fs::write(&path, "a\nb\npart").unwrap();
        let mut tail = Tail::new(&path);
        assert_eq!(lines(&mut tail, 1024).0, ["a", "b"]);
        assert_eq!(lines(&mut tail, 1024).0, Vec::<String>::new(), "the partial line waits");
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"ial\nc\n").unwrap();
        assert_eq!(lines(&mut tail, 1024).0, ["partial", "c"]);
        assert_eq!(lines(&mut tail, 1024).0, Vec::<String>::new());
    }

    #[test]
    fn a_shorter_or_replaced_file_is_read_again() {
        let path = temp("restart");
        fs::write(&path, "a\nb\n").unwrap();
        let mut tail = Tail::new(&path);
        lines(&mut tail, 1024);
        fs::write(&path, "c\n").unwrap();
        let (got, p) = lines(&mut tail, 1024);
        assert_eq!((got, p.restarted), (vec!["c".to_string()], true));
        let other = path.with_extension("new");
        fs::write(&other, "d\ne\n").unwrap();
        fs::rename(&other, &path).unwrap();
        let (got, p) = lines(&mut tail, 1024);
        assert_eq!((got, p.restarted), (vec!["d".to_string(), "e".to_string()], true), "another file of the same name");
    }

    #[test]
    fn a_budget_spreads_a_big_file_over_reads_and_a_huge_line_is_skipped() {
        let path = temp("budget");
        fs::write(&path, format!("one\ntwo\n{}\nthree\n", "x".repeat(50))).unwrap();
        let mut tail = Tail::new(&path);
        let (got, p) = lines(&mut tail, 10);
        assert_eq!((got, p.more), (vec!["one".to_string(), "two".to_string()], true));
        let mut all = Vec::new();
        for _ in 0..20 {
            all.extend(lines(&mut tail, 10).0);
        }
        assert_eq!(all, ["three"], "the line longer than the budget is dropped, the next one read");
    }

    #[test]
    fn only_regular_files_are_read() {
        let dir = temp("dir");
        let mut tail = Tail::new(dir.parent().unwrap());
        assert!(tail.read(1024, |_| {}).is_err());
        let mut tail = Tail::new("/dev/null");
        assert!(tail.read(1024, |_| {}).is_err());
    }
}
