//! Adding a repository to a project: what a name and an address may be. The app checks them as they
//! are typed, the agent again before it writes anything.

use serde::{Deserialize, Serialize};

/// Longest name of a repository's folder, longest address.
const NAME_MAX: usize = 100;
const URL_MAX: usize = 2000;

/// What `AgentCmd::AddRepo` does in the folder it names.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "kind")]
pub enum NewRepo {
    /// `git init` in its subfolder `name`: a new one, or one that is there without git (its files stay).
    Create { name: String },
    /// `git clone` of `url` into its subfolder `name`, which must not be there (or be empty).
    Clone { url: String, name: String },
}

impl NewRepo {
    pub fn name(&self) -> &str {
        match self {
            NewRepo::Create { name } | NewRepo::Clone { name, .. } => name,
        }
    }

    /// Nothing in it could be an option, a path elsewhere or a transport that runs a command.
    pub fn valid(&self) -> bool {
        valid_name(self.name())
            && match self {
                NewRepo::Create { .. } => true,
                NewRepo::Clone { url, .. } => clone_url(url).as_ref() == Some(url),
            }
    }
}

/// The name of one visible folder: no path, no option, nothing invisible.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME_MAX && name.trim() == name && !name.starts_with(['.', '-']) && !name.contains(['/', '\\']) && !name.chars().any(crate::activity::is_hidden_char)
}

/// The address to clone that was typed: `https://`, `http://`, `ssh://` or `file://`, `git@host:path`, or
/// `owner/name` for GitHub. `None`: anything else (`ext::` runs a command).
pub fn clone_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > URL_MAX || text.starts_with('-') || text.chars().any(|c| c.is_whitespace() || crate::activity::is_hidden_char(c)) {
        return None;
    }
    let word = |s: &str| !s.is_empty() && !s.starts_with(['-', '.']) && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if let Some((scheme, rest)) = text.split_once("://") {
        // What git would show whole in an error, or take otherwise than it reads: a password with a `/`, a
        // query.
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next().unwrap_or_default();
        let port = host.rsplit_once(':').filter(|_| !host.ends_with(']')).is_none_or(|(_, port)| port.chars().all(|c| c.is_ascii_digit()));
        let remote = ["https", "http", "ssh"].contains(&scheme) && !host.is_empty() && !host.starts_with('-') && port && !path.is_empty() && !path.contains(['@', '?', '#']);
        return (remote || (scheme == "file" && rest.starts_with('/'))).then(|| text.to_string());
    }
    if text.contains("::") {
        return None;
    }
    if let Some((host, path)) = text.split_once(':') {
        let (user, host) = host.split_once('@')?;
        return (word(user) && word(host) && !path.is_empty() && !path.starts_with('-')).then(|| text.to_string());
    }
    let (owner, name) = text.split_once('/')?;
    (word(owner) && word(name)).then(|| format!("https://github.com/{owner}/{}.git", name.strip_suffix(".git").unwrap_or(name)))
}

/// The folder a clone of `url` goes in by default: the last part of its path.
pub fn clone_name(url: &str) -> Option<String> {
    let last = url.trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    valid_name(name).then(|| name.to_string())
}

/// `text` without the user and password an address in it may hold.
pub fn without_credentials(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let end = after.find(|c: char| c == '/' || c.is_whitespace() || c == '\'').unwrap_or(after.len());
        rest = after[..end].rfind('@').map_or(after, |user| &after[user + 1..]);
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_visible_folder() {
        for name in ["shop-site", "shop site", "caf\u{e9}", "a"] {
            assert!(valid_name(name), "{name}");
        }
        for name in ["", ".", "..", ".git", "-x", "a/b", "/a", " a", "a\nb", "a\u{202e}b", &"x".repeat(101)] {
            assert!(!valid_name(name), "{name:?}");
        }
    }

    #[test]
    fn an_address_never_runs_a_command_nor_passes_for_an_option() {
        for url in ["https://github.com/me/shop.git", "ssh://git@host:22/me/shop", "git@github.com:me/shop.git", "file:///srv/shop.git"] {
            assert_eq!(clone_url(&format!(" {url} ")).as_deref(), Some(url));
            assert_eq!(clone_name(url).as_deref(), Some("shop"));
        }
        assert_eq!(clone_url("me/shop").as_deref(), Some("https://github.com/me/shop.git"));
        for url in [
            "",
            "ext::sh -c id",
            "ext::id",
            "--upload-pack=id",
            "-x/y",
            "https://",
            "https://-oProxyCommand=id/x",
            "ssh://-oProxyCommand=id/x",
            "git@-x:y",
            "me@host:-x",
            "/srv/shop",
            "../shop",
            "a b/c",
            "fd::3",
            "git://host/x",
            "https://me:se/cret@host/x",
            "https://me:tok@host",
            "https://host/x?token=1",
        ] {
            assert_eq!(clone_url(url), None, "{url}");
        }
        assert!(!NewRepo::Clone { url: "me/shop".into(), name: "shop".into() }.valid(), "the agent takes whole addresses only");
        assert_eq!(clone_name("https://host/.."), None);
    }

    #[test]
    fn credentials_never_show() {
        assert_eq!(without_credentials("fatal: 'https://me:tok@host/x' and https://host/y@z"), "fatal: 'https://host/x' and https://host/y@z");
        assert_eq!(without_credentials("nothing"), "nothing");
    }
}
