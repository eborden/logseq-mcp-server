//! The process environment, read once at startup into a typed [`Env`]. Nothing else in the
//! crate reads an environment variable or the home directory (`tests/env_reads.rs` checks it),
//! so every setting the server takes from its environment is listed here and parsed here.
//!
//! The config path (`LOGSEQ_MCP_CONFIG`), the tips switch (`LOGSEQ_MCP_TIPS`) and the extra directories a
//! tool may read files from (`LOGSEQ_MCP_FILE_DIRS`) follow the rules set out on `config_path`, `tips` and
//! `file_dirs` below. The session's project directory (`CLAUDE_PROJECT_DIR`) follows [`ProjectDir::parse`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::ConfigError;
use crate::dates::Clock;
use crate::project::ProjectDir;

/// Environment variable naming another config file (#118).
pub const CONFIG_PATH_ENV: &str = "LOGSEQ_MCP_CONFIG";

/// Environment variable that turns next-step tips (#44) on or off over the config file's `tips`.
pub const TIPS_ENV: &str = "LOGSEQ_MCP_TIPS";

/// Environment variable that fixes the instant the tools read as "now", in milliseconds since
/// 1970-01-01 UTC. Only the parity harness sets it, so a result that depends on
/// today's date (`last_n`, a preset) is the same on every day. Unset, the system clock is read.
///
/// A test hook, so it exists in debug builds only (`cfg!(debug_assertions)`): a release binary
/// ignores it, whatever it holds, so production has no such hook. The
/// parity job runs the debug binary.
pub const NOW_ENV: &str = "LOGSEQ_MCP_NOW";

/// Environment variable naming extra directories a tool may read files from (ADR-0039, point 7): a path
/// list in the platform's separator. It only adds to the temp and graph directories, and a bad entry never
/// stops the server from starting.
pub const FILE_DIRS_ENV: &str = "LOGSEQ_MCP_FILE_DIRS";

/// Environment variable Claude Code sets in its MCP servers: the directory the session was started in (ADR-0050 point
/// 2). With memory on it names the session's project. A bad value is no project and never stops the server.
pub const PROJECT_DIR_ENV: &str = "CLAUDE_PROJECT_DIR";

const TIPS_ON_VALUES: [&str; 4] = ["1", "true", "on", "yes"];
const TIPS_OFF_VALUES: [&str; 4] = ["0", "false", "off", "no"];

/// What the server takes from its environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    pub config_path: ConfigPath,
    pub tips: TipsOverride,
    pub clock: Clock,
    pub file_dirs: FileDirs,
    /// `None` when [`PROJECT_DIR_ENV`] is unset, empty or not absolute
    pub project_dir: Option<ProjectDir>,
}

/// The directories `LOGSEQ_MCP_FILE_DIRS` names, as written and each absolute. They are not checked
/// against the filesystem here: whether one exists is judged on every call that reads a file
/// (ADR-0039, point 7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDirs(Vec<PathBuf>);

impl FileDirs {
    pub fn as_slice(&self) -> &[PathBuf] {
        &self.0
    }
}

/// The config file's path. Absolute by construction: the MCP client picks the server's working
/// directory, so a relative path would not name the same file everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPath(PathBuf);

impl ConfigPath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// `LOGSEQ_MCP_TIPS`, which overrides the config file's `tips` when set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipsOverride {
    /// Unset or blank: the config file decides.
    Unset,
    On,
    Off,
}

impl TipsOverride {
    /// Whether tips are on, given the config file's `tips`: on unless one of them turns them off,
    /// and the variable wins over the file.
    pub fn tips_enabled(self, config_tips: Option<bool>) -> bool {
        match self {
            TipsOverride::On => true,
            TipsOverride::Off => false,
            TipsOverride::Unset => config_tips != Some(false),
        }
    }
}

impl Env {
    /// Read the process environment. The one place in the crate that does.
    ///
    /// A config path that is not valid UTF-8 is refused: read lossily, it would name another file (#806). The
    /// other variables are read lossily.
    pub fn from_process() -> Result<Env, ConfigError> {
        let mut vars = HashMap::new();
        for key in [CONFIG_PATH_ENV, TIPS_ENV, NOW_ENV, FILE_DIRS_ENV, PROJECT_DIR_ENV] {
            let Some(value) = std::env::var_os(key) else { continue };
            if key == CONFIG_PATH_ENV && value.to_str().is_none() {
                // {value:?} shows the bad bytes as escapes
                return Err(ConfigError::Validation {
                    field: CONFIG_PATH_ENV.to_owned(),
                    problem: format!("must be valid UTF-8 (got {value:?})"),
                });
            }
            vars.insert(key.to_owned(), value.to_string_lossy().into_owned());
        }
        // home_dir falls back to the passwd entry when HOME is unset.
        Env::from_vars(&vars, std::env::home_dir().as_deref())
    }

    /// Parse the variables in `vars` with `home` as the home directory. The config path is
    /// checked before tips, so a bad path is reported first. A bad `LOGSEQ_MCP_FILE_DIRS` entry is
    /// no error: it is dropped with one line on stderr (ADR-0004: stdout is the MCP channel).
    pub fn from_vars(vars: &HashMap<String, String>, home: Option<&Path>) -> Result<Env, ConfigError> {
        let config_path = config_path(vars.get(CONFIG_PATH_ENV).map(String::as_str), home)?;
        let tips = tips(vars.get(TIPS_ENV).map(String::as_str))?;
        let clock = clock(vars.get(NOW_ENV).map(String::as_str))?;
        let (file_dirs, dropped) = file_dirs(vars.get(FILE_DIRS_ENV).map(String::as_str));
        for line in dropped {
            eprintln!("{line}");
        }
        let project_dir = ProjectDir::parse(vars.get(PROJECT_DIR_ENV).map(String::as_str), home);
        Ok(Env { config_path, tips, clock, file_dirs, project_dir })
    }
}

/// `LOGSEQ_MCP_CONFIG` when set (it must be absolute), else `~/.logseq-mcp/config.json`. An
/// empty or blank variable is ignored. The error echoes the value:
/// it's a path the user set, with no secret in it.
fn config_path(raw: Option<&str>, home: Option<&Path>) -> Result<ConfigPath, ConfigError> {
    let raw = raw.unwrap_or_default();
    let path = crate::js::trim(raw);
    if path.is_empty() {
        return match home {
            Some(home) if home.is_absolute() => Ok(ConfigPath(home.join(".logseq-mcp").join("config.json"))),
            _ => Err(ConfigError::Validation {
                field: CONFIG_PATH_ENV.to_owned(),
                problem: "must be set to an absolute path, as there is no home directory to find ~/.logseq-mcp/config.json in"
                    .to_owned(),
            }),
        };
    }
    if !Path::new(path).is_absolute() {
        return Err(ConfigError::Validation {
            field: CONFIG_PATH_ENV.to_owned(),
            problem: format!("must be an absolute path (got \"{raw}\")"),
        });
    }
    Ok(ConfigPath(PathBuf::from(path)))
}

/// `LOGSEQ_MCP_TIPS`, case-insensitive with surrounding whitespace ignored (as `trim()` does). Any other value is an
/// error, so a typo such as `disabled` can't leave tips on silently. The message echoes the
/// value, which holds no secret.
fn tips(raw: Option<&str>) -> Result<TipsOverride, ConfigError> {
    let Some(raw) = raw else { return Ok(TipsOverride::Unset) };
    let flag = crate::js::trim(raw).to_lowercase();
    if flag.is_empty() {
        Ok(TipsOverride::Unset)
    } else if TIPS_OFF_VALUES.contains(&flag.as_str()) {
        Ok(TipsOverride::Off)
    } else if TIPS_ON_VALUES.contains(&flag.as_str()) {
        Ok(TipsOverride::On)
    } else {
        Err(ConfigError::Validation {
            field: TIPS_ENV.to_owned(),
            problem: format!("must be one of {} (got \"{raw}\")", [TIPS_ON_VALUES, TIPS_OFF_VALUES].concat().join(", ")),
        })
    }
}

/// `LOGSEQ_MCP_NOW`: a whole number of milliseconds since 1970-01-01 UTC, or unset (blank counts as
/// unset) for the system clock. The message echoes the value, which holds no secret. A release build
/// ignores the variable, even a bad value (see [`NOW_ENV`]).
fn clock(raw: Option<&str>) -> Result<Clock, ConfigError> {
    // A test hook, kept: the parity cases and the cargo parity test run on a fixed clock through this
    // variable, which is why only a debug build reads it.
    if !cfg!(debug_assertions) {
        return Ok(Clock::System);
    }
    let text = crate::js::trim(raw.unwrap_or_default());
    if text.is_empty() {
        return Ok(Clock::System);
    }
    match text.parse::<i64>() {
        Ok(ms) => Ok(Clock::Fixed(ms)),
        Err(_) => Err(ConfigError::Validation {
            field: NOW_ENV.to_owned(),
            problem: format!("must be a whole number of milliseconds since 1970-01-01 UTC (got \"{}\")", raw.unwrap_or_default()),
        }),
    }
}

/// `LOGSEQ_MCP_FILE_DIRS`: a path list split with `std::env::split_paths`, each entry kept as written (no
/// trimming: a directory name may hold spaces). It never fails. An empty entry or one that is not an
/// absolute path is dropped, and the second value holds one stderr line for each. An entry that does
/// not exist is kept: a scratch directory is often made after the server starts. An unset or empty
/// variable is no entries and no line.
///
/// The value is read lossily (`to_string_lossy` in [`Env::from_process`]), so an entry that is not valid
/// UTF-8 names a directory that does not exist and adds nothing.
fn file_dirs(raw: Option<&str>) -> (FileDirs, Vec<String>) {
    let raw = raw.unwrap_or_default();
    if raw.is_empty() {
        return (FileDirs::default(), Vec::new());
    }
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for entry in std::env::split_paths(raw) {
        if entry.as_os_str().is_empty() {
            dropped.push(format!("{FILE_DIRS_ENV}: ignoring an empty entry"));
        } else if !entry.is_absolute() {
            // {:?} keeps a stray newline in an entry on this one line
            dropped.push(format!("{FILE_DIRS_ENV}: ignoring {:?}, which is not an absolute path", entry.display().to_string()));
        } else {
            kept.push(entry);
        }
    }
    (FileDirs(kept), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Option<&'static Path> {
        Some(Path::new("/home/alice"))
    }

    fn vars(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn env(pairs: &[(&str, &str)], home: Option<&Path>) -> Result<Env, ConfigError> {
        Env::from_vars(&vars(pairs), home)
    }

    fn message(result: Result<Env, ConfigError>) -> String {
        match result {
            Err(error @ ConfigError::Validation { .. }) => error.to_string(),
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[test]
    fn unset_with_a_home_directory_is_the_default_path() {
        let env = env(&[], home()).unwrap();
        assert_eq!(env.config_path.as_path(), Path::new("/home/alice/.logseq-mcp/config.json"));
        assert_eq!(env.tips, TipsOverride::Unset);
        for blank in ["", "   "] {
            let env = Env::from_vars(&vars(&[(CONFIG_PATH_ENV, blank)]), home()).unwrap();
            assert_eq!(env.config_path.as_path(), Path::new("/home/alice/.logseq-mcp/config.json"));
        }
    }

    #[test]
    fn an_absolute_path_is_used_trimmed() {
        let env = env(&[(CONFIG_PATH_ENV, " /tmp/instance/config.json ")], None).unwrap();
        assert_eq!(env.config_path.as_path(), Path::new("/tmp/instance/config.json"));
    }

    #[test]
    fn a_relative_path_is_refused() {
        assert_eq!(
            message(env(&[(CONFIG_PATH_ENV, "relative/config.json")], home())),
            "Configuration validation failed: LOGSEQ_MCP_CONFIG must be an absolute path (got \"relative/config.json\")"
        );
    }

    #[test]
    fn unset_without_a_home_directory_is_refused() {
        for home in [None, Some(Path::new("")), Some(Path::new("relative"))] {
            let text = message(env(&[], home));
            assert!(text.starts_with("Configuration validation failed: LOGSEQ_MCP_CONFIG must be set"), "{home:?}: {text}");
        }
    }

    #[test]
    fn tips_accepts_the_pinned_values() {
        for (value, expected) in [
            ("on", TipsOverride::On),
            (" TRUE ", TipsOverride::On),
            ("1", TipsOverride::On),
            ("Yes", TipsOverride::On),
            ("off", TipsOverride::Off),
            ("False", TipsOverride::Off),
            ("0", TipsOverride::Off),
            ("no", TipsOverride::Off),
            ("", TipsOverride::Unset),
            ("  ", TipsOverride::Unset),
        ] {
            assert_eq!(env(&[(TIPS_ENV, value)], home()).unwrap().tips, expected, "{value:?}");
        }
    }

    #[test]
    fn values_are_trimmed_as_rust_trims() {
        assert_eq!(env(&[(TIPS_ENV, "\u{85}off")], home()).unwrap().tips, TipsOverride::Off);
        assert_eq!(env(&[(TIPS_ENV, "\u{85}")], home()).unwrap().tips, TipsOverride::Unset);
        let env = env(&[(CONFIG_PATH_ENV, "\u{85}/tmp/instance/config.json")], None).unwrap();
        assert_eq!(env.config_path.as_path(), Path::new("/tmp/instance/config.json"));
    }

    #[test]
    fn a_bad_tips_value_is_refused_and_echoed() {
        assert_eq!(
            message(env(&[(TIPS_ENV, "disabled")], home())),
            "Configuration validation failed: LOGSEQ_MCP_TIPS must be one of 1, true, on, yes, 0, false, off, no (got \"disabled\")"
        );
    }

    #[test]
    fn the_config_path_is_checked_before_tips() {
        let text = message(env(&[(CONFIG_PATH_ENV, "relative"), (TIPS_ENV, "disabled")], home()));
        assert!(text.contains("LOGSEQ_MCP_CONFIG"), "{text}");
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_ignores_the_variable_whatever_it_holds() {
        for value in ["1741750200000", "yesterday", ""] {
            assert_eq!(env(&[(NOW_ENV, value)], home()).unwrap().clock, Clock::System, "{value:?}");
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_clock_is_the_system_one_unless_an_instant_is_fixed() {
        assert_eq!(env(&[], home()).unwrap().clock, Clock::System);
        assert_eq!(env(&[(NOW_ENV, "  ")], home()).unwrap().clock, Clock::System);
        assert_eq!(env(&[(NOW_ENV, " 1741750200000 ")], home()).unwrap().clock, Clock::Fixed(1_741_750_200_000));
        assert_eq!(env(&[(NOW_ENV, "-1")], home()).unwrap().clock, Clock::Fixed(-1));
        for bad in ["yesterday", "1.5", "2025-03-12T03:30:00Z", "1e3"] {
            assert_eq!(
                message(env(&[(NOW_ENV, bad)], home())),
                format!("Configuration validation failed: LOGSEQ_MCP_NOW must be a whole number of milliseconds since 1970-01-01 UTC (got \"{bad}\")")
            );
        }
    }

    #[test]
    fn the_project_directory_is_kept_only_when_it_is_absolute_and_never_fails_the_start() {
        for bad in ["", "  ", "relative/project-atlas", "~/project-atlas"] {
            assert_eq!(env(&[(PROJECT_DIR_ENV, bad)], home()).unwrap().project_dir, None, "{bad:?}");
        }
        assert_eq!(env(&[], home()).unwrap().project_dir, None);
        let env = env(&[(PROJECT_DIR_ENV, "/home/alice/project atlas ")], home()).unwrap();
        // not trimmed: a directory name may end in a space
        assert_eq!(env.project_dir, ProjectDir::parse(Some("/home/alice/project atlas "), home()));
        assert!(env.project_dir.is_some());
    }

    #[test]
    fn the_variable_wins_over_the_config_file() {
        assert!(TipsOverride::Unset.tips_enabled(None));
        assert!(TipsOverride::Unset.tips_enabled(Some(true)));
        assert!(!TipsOverride::Unset.tips_enabled(Some(false)));
        assert!(TipsOverride::On.tips_enabled(Some(false)));
        assert!(!TipsOverride::Off.tips_enabled(Some(true)));
    }

    #[test]
    fn file_dirs_are_unset_or_split_in_the_platform_separator() {
        assert_eq!(env(&[], home()).unwrap().file_dirs, FileDirs::default());
        assert_eq!(env(&[(FILE_DIRS_ENV, "")], home()).unwrap().file_dirs, FileDirs::default());
        let value = std::env::join_paths(["/srv/jobs", "/home/alice/scratch dir/", "/not/made/yet"]).unwrap();
        let env = env(&[(FILE_DIRS_ENV, value.to_str().unwrap())], home()).unwrap();
        assert_eq!(
            env.file_dirs.as_slice(),
            [PathBuf::from("/srv/jobs"), PathBuf::from("/home/alice/scratch dir/"), PathBuf::from("/not/made/yet")]
        );
    }

    #[test]
    fn a_bad_file_dirs_entry_is_dropped_with_one_line_each_and_never_an_error() {
        let (dirs, dropped) = file_dirs(Some("/srv/jobs::relative/dir:~/notes:/srv/other:"));
        assert_eq!(dirs.as_slice(), [PathBuf::from("/srv/jobs"), PathBuf::from("/srv/other")]);
        assert_eq!(
            dropped,
            [
                "LOGSEQ_MCP_FILE_DIRS: ignoring an empty entry",
                "LOGSEQ_MCP_FILE_DIRS: ignoring \"relative/dir\", which is not an absolute path",
                "LOGSEQ_MCP_FILE_DIRS: ignoring \"~/notes\", which is not an absolute path",
                "LOGSEQ_MCP_FILE_DIRS: ignoring an empty entry",
            ]
        );
        assert!(dropped.iter().all(|line| !line.contains('\n')));
        // the whole call still succeeds
        assert!(env(&[(FILE_DIRS_ENV, "relative/dir"), (CONFIG_PATH_ENV, "/tmp/c.json")], None).unwrap().file_dirs.as_slice().is_empty());
        // a newline inside an entry stays on one line
        let (_, dropped) = file_dirs(Some("rel\native"));
        assert_eq!(dropped.len(), 1);
        assert!(!dropped[0].contains('\n'), "{dropped:?}");
    }
}
