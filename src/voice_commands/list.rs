//! The slash command names that can be spoken, and where they come from.
//!
//! Built-in names, the skills and commands in the local `~/.claude`, and those
//! of one SSH host. A background task keeps the list fresh, so a dictation only
//! ever reads the last one.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use crate::config::VoiceCommandsConfig;
use crate::dictionary::normalise;
use crate::error::{Error, Result};

/// Commands that are part of Claude Code.
pub const BUILT_IN: &[&str] = &[
    "agents",
    "clear",
    "code-review",
    "compact",
    "config",
    "context",
    "cost",
    "doctor",
    "effort",
    "exit",
    "export",
    "fast",
    "help",
    "hooks",
    "init",
    "login",
    "logout",
    "loop",
    "mcp",
    "memory",
    "model",
    "permissions",
    "plugin",
    "quit",
    "resume",
    "review",
    "rewind",
    "run",
    "schedule",
    "security-review",
    "simplify",
    "status",
    "usage",
];

/// Time between two refreshes.
const REFRESH_INTERVAL: Duration = Duration::from_hours(1);

/// Longest the whole SSH call may take; connecting has its own shorter limit.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(10);

/// Lists file names only. `-L` because skills may be symlinks.
const REMOTE_LIST: &str = "find -L .claude/skills .claude/commands -maxdepth 2 -name '*.md'";

const MAX_NAME_LEN: usize = 64;
const MAX_NAMES: usize = 500;
const MAX_REMOTE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    BuiltIn,
    Local,
    Remote(String),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BuiltIn => write!(f, "built in"),
            Self::Local => write!(f, "this computer"),
            Self::Remote(host) => write!(f, "{host}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownCommand {
    /// Name without the slash.
    pub name: String,
    pub source: Source,
}

/// The files the list is built from.
#[derive(Debug, Clone)]
pub struct ListPaths {
    /// The local `~/.claude`.
    pub claude_dir: PathBuf,
    /// The last good list of the SSH host.
    pub cache: PathBuf,
}

impl ListPaths {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            claude_dir: dirs::home_dir().unwrap_or_default().join(".claude"),
            cache: data_dir.join("voice-commands.json"),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RemoteCache {
    host: String,
    names: Vec<String>,
}

/// All names known without asking the SSH host, sorted. For a name in several
/// places the local one wins, then the host's, then the built-in.
pub fn known_commands(config: &VoiceCommandsConfig, paths: &ListPaths) -> Vec<KnownCommand> {
    let host = &config.source_host;
    let local = local_names(&paths.claude_dir)
        .into_iter()
        .map(|name| (name, Source::Local));
    let remote = cached_names(&paths.cache, host)
        .into_iter()
        .map(|name| (name, Source::Remote(host.clone())));
    let built_in = BUILT_IN
        .iter()
        .map(|name| ((*name).to_string(), Source::BuiltIn));

    let mut seen = HashSet::new();
    let mut commands: Vec<KnownCommand> = local
        .chain(remote)
        .chain(built_in)
        .filter(|(name, _)| seen.insert(normalise(name)))
        .map(|(name, source)| KnownCommand { name, source })
        .collect();
    commands.sort_by(|a, b| a.name.cmp(&b.name));
    commands
}

/// Names of the skills and commands under a local `.claude` folder.
fn local_names(claude_dir: &Path) -> Vec<String> {
    let entries = |folder: &str| {
        std::fs::read_dir(claude_dir.join(folder))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
    };
    let skills = entries("skills").map(|path| path.join("SKILL.md"));
    let files: Vec<PathBuf> = skills
        .chain(entries("commands"))
        .filter(|path| path.is_file())
        .collect();
    names_from_paths(files.iter().map(PathBuf::as_path))
}

/// The names that `skills/<name>/SKILL.md` and `commands/<name>.md` stand for.
/// Everything else, and any name that is not plain ASCII, is left out.
fn names_from_paths<'a>(paths: impl Iterator<Item = &'a Path>) -> Vec<String> {
    let folder_name = |path: &Path| Some(path.file_name()?.to_str()?.to_string());
    paths
        .filter_map(|path| {
            let folder = path.parent()?;
            if path.file_name()? == "SKILL.md" && folder_name(folder.parent()?)? == "skills" {
                folder_name(folder)
            } else if path.extension()? == "md" && folder_name(folder)? == "commands" {
                Some(path.file_stem()?.to_str()?.to_string())
            } else {
                None
            }
        })
        .filter(|name| is_valid_name(name))
        .take(MAX_NAMES)
        .collect()
}

fn is_valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN
        && name.contains(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The last good list of `host`; empty for another host or an unreadable file.
fn cached_names(cache: &Path, host: &str) -> Vec<String> {
    if host.is_empty() {
        return Vec::new();
    }
    std::fs::read_to_string(cache)
        .ok()
        .and_then(|json| serde_json::from_str::<RemoteCache>(&json).ok())
        .filter(|cached| cached.host == host)
        .map(|cached| cached.names)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| is_valid_name(name))
        .take(MAX_NAMES)
        .collect()
}

async fn store_names(cache: &Path, host: &str, names: Vec<String>) -> Result<()> {
    let cached = RemoteCache {
        host: host.to_string(),
        names,
    };
    tokio::fs::write(cache, serde_json::to_string(&cached)?).await?;
    Ok(())
}

/// Arguments for a listing that never prompts. `None` if `host` is not a host
/// name: a leading "-" would be read as an SSH option.
fn ssh_args(host: &str) -> Option<[&str; 8]> {
    if host.is_empty() || host.starts_with('-') || host.contains(char::is_whitespace) {
        return None;
    }
    Some([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=5",
        "--",
        host,
        REMOTE_LIST,
    ])
}

/// How the SSH host is asked. Tests put a stand-in program in place of `ssh`.
struct Ssh {
    program: &'static str,
    /// Arguments before those of [`ssh_args`].
    leading_args: Vec<String>,
    time_limit: Duration,
}

impl Default for Ssh {
    fn default() -> Self {
        Self {
            program: "ssh",
            leading_args: Vec::new(),
            time_limit: REMOTE_TIMEOUT,
        }
    }
}

/// Ask the SSH host for its names.
async fn fetch_names(ssh: &Ssh, host: &str) -> Result<Vec<String>> {
    let args = ssh_args(host).ok_or_else(|| {
        Error::Config(format!("voice_commands.source_host \"{host}\" is invalid"))
    })?;
    let mut child = tokio::process::Command::new(ssh.program)
        .args(&ssh.leading_args)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take();
    let listing = async {
        let mut bytes = Vec::new();
        if let Some(stdout) = stdout {
            stdout
                .take(MAX_REMOTE_BYTES)
                .read_to_end(&mut bytes)
                .await?;
        }
        Ok::<_, Error>((bytes, child.wait().await?))
    };
    let (bytes, status) = tokio::time::timeout(ssh.time_limit, listing)
        .await
        .map_err(|_| Error::Platform("ssh took too long".to_string()))??;
    names_from_listing(status.code(), &String::from_utf8_lossy(&bytes))
}

/// `find` exits with 1 when one of the two folders is missing, which is fine as
/// long as the other one has names. SSH itself fails with 255.
fn names_from_listing(exit_code: Option<i32>, listing: &str) -> Result<Vec<String>> {
    let names = names_from_paths(listing.lines().map(Path::new));
    if matches!(exit_code, Some(0 | 1)) && !names.is_empty() {
        Ok(names)
    } else {
        Err(Error::Platform(format!(
            "no command names from ssh (exit code {exit_code:?})"
        )))
    }
}

/// The current names, and the way to ask for a refresh.
pub struct CommandList {
    names: watch::Receiver<Vec<KnownCommand>>,
    config: watch::Sender<VoiceCommandsConfig>,
}

impl CommandList {
    /// Start the background task that refreshes the list now, every hour, and
    /// on [`CommandList::refresh`].
    pub fn spawn(config: VoiceCommandsConfig, paths: ListPaths) -> Self {
        Self::spawn_with(config, paths, Ssh::default())
    }

    fn spawn_with(config: VoiceCommandsConfig, paths: ListPaths, ssh: Ssh) -> Self {
        let (config_tx, mut config_rx) = watch::channel(config);
        let (names_tx, names_rx) = watch::channel(Vec::new());
        tokio::spawn(async move {
            loop {
                let config = config_rx.borrow_and_update().clone();
                if config.enabled {
                    // What is on this computer first: the host may be slow or away.
                    publish(&names_tx, &config, &paths).await;
                    if !config.source_host.is_empty() {
                        let host = &config.source_host;
                        let stored = match fetch_names(&ssh, host).await {
                            Ok(names) => store_names(&paths.cache, host, names).await,
                            Err(e) => Err(e),
                        };
                        match stored {
                            Ok(()) => publish(&names_tx, &config, &paths).await,
                            Err(e) => tracing::warn!(
                                "Slash commands of {host} not refreshed, keeping the old list: {e}"
                            ),
                        }
                    }
                }
                tokio::select! {
                    () = tokio::time::sleep(REFRESH_INTERVAL) => {}
                    changed = config_rx.changed() => if changed.is_err() { break },
                }
            }
        });
        Self {
            names: names_rx,
            config: config_tx,
        }
    }

    /// The last list. Never waits for a refresh.
    pub fn current(&self) -> Vec<KnownCommand> {
        self.names.borrow().clone()
    }

    /// Refresh in the background with a new configuration.
    pub fn refresh(&self, config: &VoiceCommandsConfig) {
        self.config.send_replace(config.clone());
    }

    /// A list that never changes.
    #[cfg(test)]
    pub fn fixed(names: Vec<KnownCommand>) -> Self {
        Self {
            names: watch::channel(names).1,
            config: watch::channel(VoiceCommandsConfig::default()).0,
        }
    }
}

async fn publish(
    names: &watch::Sender<Vec<KnownCommand>>,
    config: &VoiceCommandsConfig,
    paths: &ListPaths,
) {
    let (config, paths) = (config.clone(), paths.clone());
    match tokio::task::spawn_blocking(move || known_commands(&config, &paths)).await {
        Ok(commands) => {
            tracing::debug!("{} slash commands known", commands.len());
            names.send_replace(commands);
        }
        Err(e) => tracing::warn!("Slash commands not refreshed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A data folder and a `.claude` with one skill, one command, and files
    /// that are neither.
    fn setup() -> (tempfile::TempDir, ListPaths) {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = ListPaths {
            claude_dir: dir.path().join(".claude"),
            cache: dir.path().join("voice-commands.json"),
        };
        for file in [
            "skills/details/SKILL.md",
            "skills/empty/notes.md",
            "commands/code-review.md",
            "commands/group/nested.md",
            "commands/notes.txt",
        ] {
            add_file(&paths, file);
        }
        (dir, paths)
    }

    fn add_file(paths: &ListPaths, file: &str) {
        let path = paths.claude_dir.join(file);
        std::fs::create_dir_all(path.parent().expect("has a parent")).expect("mkdir");
        std::fs::write(path, "").expect("write");
    }

    fn with_host(host: &str) -> VoiceCommandsConfig {
        VoiceCommandsConfig {
            source_host: host.to_string(),
            ..VoiceCommandsConfig::default()
        }
    }

    /// A shell script in place of `ssh`; its `$*` are the arguments for `ssh`.
    fn stand_in(script: &str) -> Ssh {
        Ssh {
            program: "sh",
            leading_args: ["-c", script, "ssh"].map(String::from).to_vec(),
            ..Ssh::default()
        }
    }

    fn source_of(commands: &[KnownCommand], name: &str) -> Option<Source> {
        let mut found = commands.iter().filter(|c| c.name == name);
        let source = found.next().map(|c| c.source.clone());
        assert!(found.next().is_none(), "{name} is listed twice");
        source
    }

    #[test]
    fn local_skills_and_commands_join_the_built_in_names() {
        let (_dir, paths) = setup();
        let commands = known_commands(&with_host(""), &paths);
        assert_eq!(source_of(&commands, "details"), Some(Source::Local));
        assert_eq!(source_of(&commands, "code-review"), Some(Source::Local));
        assert_eq!(source_of(&commands, "compact"), Some(Source::BuiltIn));
        for name in ["empty", "nested", "notes", "group"] {
            assert_eq!(source_of(&commands, name), None, "{name}");
        }
    }

    #[test]
    fn missing_folders_leave_the_built_in_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = ListPaths {
            claude_dir: dir.path().join("none"),
            cache: dir.path().join("none.json"),
        };
        let commands = known_commands(&with_host("dev"), &paths);
        assert_eq!(commands.len(), BUILT_IN.len());
    }

    #[tokio::test]
    async fn the_last_good_remote_list_is_used_for_its_own_host_only() {
        let (_dir, paths) = setup();
        let names = ["queue", "details", "review", "bad name", "$(x)"].map(String::from);
        store_names(&paths.cache, "dev", names.to_vec())
            .await
            .expect("store");

        let commands = known_commands(&with_host("dev"), &paths);
        let remote = Some(Source::Remote("dev".to_string()));
        assert_eq!(source_of(&commands, "queue"), remote);
        assert_eq!(source_of(&commands, "review"), remote);
        assert_eq!(source_of(&commands, "details"), Some(Source::Local));
        assert_eq!(source_of(&commands, "bad name"), None);
        assert_eq!(source_of(&commands, "$(x)"), None);

        for host in ["", "other"] {
            let commands = known_commands(&with_host(host), &paths);
            assert_eq!(source_of(&commands, "queue"), None, "{host}");
        }
    }

    #[test]
    fn remote_listing_is_validated() {
        let long = "x".repeat(MAX_NAME_LEN + 1);
        let listing = format!(
            ".claude/skills/wait-what/SKILL.md\n.claude/skills/wait-what/EXTRA.md\n\
             .claude/skills/README.md\n.claude/skills/a;b/SKILL.md\n.claude/skills/--/SKILL.md\n\
             .claude/skills/{long}/SKILL.md\n.claude/commands/new_page.md\n\
             .claude/commands/été.md\n.claude/commands/a b.md\nWelcome!\n"
        );
        for code in [0, 1] {
            let names = names_from_listing(Some(code), &listing).expect("a good listing");
            assert_eq!(names, ["wait-what", "new_page"]);
        }
        assert!(names_from_listing(Some(255), &listing).is_err());
        assert!(names_from_listing(None, &listing).is_err());
        assert!(names_from_listing(Some(0), "").is_err());

        let many: Vec<String> = (0..=MAX_NAMES)
            .map(|i| format!(".claude/commands/c{i}.md"))
            .collect();
        let names = names_from_listing(Some(0), &many.join("\n")).expect("a good listing");
        assert_eq!(names.len(), MAX_NAMES);
    }

    #[test]
    fn ssh_never_prompts_and_never_takes_the_host_as_an_option() {
        let args = ssh_args("dev").expect("valid host");
        assert!(args.contains(&"BatchMode=yes"));
        assert!(args.contains(&"ConnectTimeout=5"));
        assert_eq!(args[5..], ["--", "dev", REMOTE_LIST]);
        for host in ["", "-oProxyCommand=x", "dev rm"] {
            assert_eq!(ssh_args(host), None, "{host}");
        }
    }

    #[tokio::test]
    async fn the_host_is_asked_and_its_answer_checked() {
        let ssh = stand_in(
            "case \"$*\" in *'BatchMode=yes'*' -- dev find '*) echo .claude/skills/queue/SKILL.md;; esac",
        );
        let names = fetch_names(&ssh, "dev").await.expect("a good listing");
        assert_eq!(names, ["queue"]);

        let ssh = stand_in("echo .claude/skills/queue/SKILL.md; exit 255");
        assert!(fetch_names(&ssh, "dev").await.is_err());
    }

    #[tokio::test]
    async fn a_slow_host_is_given_up_and_its_ssh_is_ended() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        let script = format!("echo $$ > '{}'; exec sleep 20", pid_file.display());
        let ssh = Ssh {
            time_limit: Duration::from_millis(300),
            ..stand_in(&script)
        };
        let error = fetch_names(&ssh, "dev").await.expect_err("too slow");
        assert!(error.to_string().contains("took too long"), "{error}");

        let pid = std::fs::read_to_string(pid_file).expect("the stand-in ran");
        let is_running = async || {
            tokio::process::Command::new("sh")
                .args(["-c", "kill -0 \"$1\"", "sh", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .await
                .expect("sh runs")
                .success()
        };
        let ended = async {
            while is_running().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ended)
            .await
            .expect("ssh is ended");
    }

    #[tokio::test]
    async fn an_oversized_listing_is_refused() {
        // Every line is a good name, so only the size limit can refuse it.
        let script = |bytes: u64| {
            stand_in(&format!(
                "yes .claude/commands/queue.md | head -c {bytes}; exit $?"
            ))
        };
        let listing = fetch_names(&script(MAX_REMOTE_BYTES / 2), "dev").await;
        assert!(listing.is_ok(), "{listing:?}");
        let error = fetch_names(&script(MAX_REMOTE_BYTES * 3), "dev")
            .await
            .expect_err("too long");
        assert!(error.to_string().contains("exit code"), "{error}");
    }

    #[tokio::test]
    async fn a_good_listing_is_published_and_kept() {
        let (_dir, paths) = setup();
        let ssh = stand_in("echo .claude/skills/queue/SKILL.md");
        let mut list = CommandList::spawn_with(with_host("dev"), paths.clone(), ssh);
        let published = list
            .names
            .wait_for(|names| source_of(names, "queue").is_some());
        tokio::time::timeout(Duration::from_secs(5), published)
            .await
            .expect("published in time")
            .expect("still running");
        assert_eq!(cached_names(&paths.cache, "dev"), ["queue"]);
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_old_list_and_a_reload_updates_it() {
        let (dir, paths) = setup();
        store_names(&paths.cache, "dev", vec!["queue".to_string()])
            .await
            .expect("store");
        let asked = dir.path().join("asked");
        let ssh = stand_in(&format!("echo >> '{}'; exit 255", asked.display()));
        let mut list = CommandList::spawn_with(with_host("dev"), paths.clone(), ssh);
        list.names.changed().await.expect("first list");
        assert!(source_of(&list.current(), "queue").is_some());

        add_file(&paths, "skills/talk/SKILL.md");
        assert_eq!(source_of(&list.current(), "talk"), None);
        // Handled after the first refresh, so after the host has failed once.
        list.refresh(&with_host("dev"));
        list.names.changed().await.expect("second list");
        assert!(asked.exists());
        let commands = list.current();
        assert_eq!(source_of(&commands, "talk"), Some(Source::Local));
        assert!(source_of(&commands, "queue").is_some());
    }
}
