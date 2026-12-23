//! Repo-local config resolution: first file wins, no merging, no upward traversal.
//!
//! `resolve_path` takes an explicit cwd and home, so these tests never read the real `HOME`.
//! `load_from` takes an injected environment lookup, so no test mutates the process environment.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{TempDir, write_file};
use readyourvid::config::{
    CONFIG_DIR_NAME, CONFIG_FILE_NAME, ENV_API_KEY, ENV_BASE_URL, ENV_MODEL, REPO_CONFIG_FILE_NAME,
    load_from, load_with_path, resolve_path,
};
use readyourvid::error::Error;

fn config_text(tag: &str) -> String {
    format!(
        "base_url = \"https://{tag}.example\"\n\
         model = \"{tag}-model\"\n\
         api_key = \"{tag}-key\"\n"
    )
}

fn layout(temp: &TempDir) -> (PathBuf, PathBuf) {
    let cwd = temp.path().join("cwd");
    let home = temp.path().join("home");
    fs::create_dir_all(&cwd).expect("create cwd");
    fs::create_dir_all(&home).expect("create home");
    (cwd, home)
}

fn repo_config(cwd: &Path) -> PathBuf {
    cwd.join(REPO_CONFIG_FILE_NAME)
}

fn home_config(home: &Path) -> PathBuf {
    home.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME)
}

fn remove_if_present(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("could not remove {}: {error}", path.display()),
    }
}

#[test]
fn resolution_is_first_match_wins_across_every_combination() {
    let temp = TempDir::new("config-precedence");
    let (cwd, home) = layout(&temp);
    let explicit = temp.path().join("explicit.toml");
    let repo = repo_config(&cwd);
    let user = home_config(&home);

    // (explicit present, repo present, home present)
    let cases = [
        (true, true, true),
        (true, true, false),
        (true, false, true),
        (true, false, false),
        (false, true, true),
        (false, true, false),
        (false, false, true),
        (false, false, false),
    ];

    for (has_explicit, has_repo, has_home) in cases {
        remove_if_present(&explicit);
        remove_if_present(&repo);
        remove_if_present(&user);
        if has_explicit {
            write_file(&explicit, &config_text("explicit"));
        }
        if has_repo {
            write_file(&repo, &config_text("repo"));
        }
        if has_home {
            write_file(&user, &config_text("home"));
        }

        let expected = if has_explicit {
            explicit.clone()
        } else if has_repo {
            repo.clone()
        } else {
            user.clone()
        };
        let resolved = resolve_path(has_explicit.then_some(explicit.as_path()), &cwd, &home)
            .expect("resolution succeeds");
        assert_eq!(
            resolved, expected,
            "explicit={has_explicit} repo={has_repo} home={has_home}"
        );
    }
}

#[test]
fn a_missing_explicit_path_is_fatal_and_never_falls_back() {
    let temp = TempDir::new("config-explicit-missing");
    let (cwd, home) = layout(&temp);
    write_file(&repo_config(&cwd), &config_text("repo"));
    write_file(&home_config(&home), &config_text("home"));
    let missing = temp.path().join("missing.toml");

    let error = load_with_path(Some(&missing)).expect_err("missing explicit path must fail");

    match error {
        Error::ConfigRead { path, .. } => assert_eq!(path, missing),
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn fields_are_never_merged_from_the_losing_file() {
    let temp = TempDir::new("config-no-merge");
    let (cwd, home) = layout(&temp);
    let repo = repo_config(&cwd);
    // The repo file wins but omits `api_key`; the home file has it and must not be consulted.
    write_file(
        &repo,
        "base_url = \"https://repo.example\"\nmodel = \"repo-model\"\n",
    );
    write_file(&home_config(&home), &config_text("home"));

    let resolved = resolve_path(None, &cwd, &home).expect("resolution succeeds");
    assert_eq!(resolved, repo, "the repo-local file wins");
    let error = load_from(&resolved, |_| None).expect_err("no merge can supply api_key");

    match error {
        Error::MissingConfigField { field, .. } => assert_eq!(field, "api_key"),
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn environment_overrides_only_the_fields_it_sets() {
    let temp = TempDir::new("config-env");
    let (cwd, home) = layout(&temp);
    let repo = repo_config(&cwd);
    write_file(&repo, &config_text("repo"));
    let resolved = resolve_path(None, &cwd, &home).expect("resolution succeeds");
    let lookup = |name: &str| match name {
        ENV_MODEL => Some("env-model".to_owned()),
        ENV_API_KEY => Some("env-key".to_owned()),
        _ => None,
    };

    let config = load_from(&resolved, lookup).expect("config loads");

    assert_eq!(config.llm.base_url, "https://repo.example");
    assert_eq!(config.llm.model, "env-model");
    assert_eq!(config.llm.api_key.expose_secret(), "env-key");
}

#[test]
fn load_with_path_reads_the_explicit_file() {
    let temp = TempDir::new("config-explicit-load");
    let (cwd, home) = layout(&temp);
    write_file(
        &repo_config(&cwd),
        "timeout_seconds = 60\ncontext_budget_tokens = 1000\n",
    );
    write_file(
        &home_config(&home),
        "timeout_seconds = 60\ncontext_budget_tokens = 1000\n",
    );
    let explicit = temp.path().join("explicit.toml");
    write_file(
        &explicit,
        &format!(
            "{}timeout_seconds = 123\ncontext_budget_tokens = 4321\n",
            config_text("explicit")
        ),
    );

    let config = load_with_path(Some(&explicit)).expect("explicit file loads");

    // These two fields have no environment override, so the value proves the explicit file won.
    assert_eq!(config.request_timeout.as_secs(), 123);
    assert_eq!(config.context_budget_tokens, 4321);
}

#[test]
fn the_environment_alone_satisfies_the_config_when_no_file_exists() {
    let temp = TempDir::new("config-env-only");
    let (cwd, home) = layout(&temp);
    let resolved = resolve_path(None, &cwd, &home).expect("resolution succeeds");
    let lookup = |name: &str| match name {
        ENV_BASE_URL => Some("https://env.example".to_owned()),
        ENV_MODEL => Some("env-model".to_owned()),
        ENV_API_KEY => Some("env-key".to_owned()),
        _ => None,
    };

    let config = load_from(&resolved, lookup).expect("environment alone is enough");

    assert_eq!(config.llm.base_url, "https://env.example");
    assert_eq!(config.llm.model, "env-model");
    assert_eq!(config.llm.api_key.expose_secret(), "env-key");
}

#[test]
fn a_missing_file_and_empty_environment_reports_a_missing_field() {
    let temp = TempDir::new("config-empty");
    let (cwd, home) = layout(&temp);
    let resolved = resolve_path(None, &cwd, &home).expect("resolution succeeds");

    let error = load_from(&resolved, |_| None).expect_err("nothing supplies the config");

    match error {
        Error::MissingConfigField { field, .. } => assert_eq!(field, "base_url"),
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn a_parent_directory_config_is_not_inherited() {
    let temp = TempDir::new("config-traversal");
    let (cwd, home) = layout(&temp);
    let parent = cwd.join("parent");
    let nested = parent.join("nested");
    fs::create_dir_all(&nested).expect("create nested cwd");
    write_file(&parent.join(REPO_CONFIG_FILE_NAME), &config_text("parent"));

    let resolved = resolve_path(None, &nested, &home).expect("resolution succeeds");

    assert_ne!(
        resolved,
        parent.join(REPO_CONFIG_FILE_NAME),
        "a parent config must be ignored"
    );
    assert_eq!(resolved, home_config(&home));
}

#[test]
fn the_committed_example_file_loads_without_unknown_fields() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("readyourvid.example.toml");

    let config = load_from(&path, |_| None).expect("the example file must match the loader");

    assert_eq!(config.llm.base_url, "https://api.openai.com/v1");
    assert_eq!(config.llm.model, "gpt-6.2-sol");
    assert_eq!(config.request_timeout.as_secs(), 60);
    assert_eq!(config.context_budget_tokens, 100_000);
}

#[test]
fn config_parse_errors_never_echo_the_file_contents() {
    let temp = TempDir::new("config-parse-redact");
    let cases = [
        ("unterminated", "api_key = \"secret-value\n", "secret-value"),
        (
            "wrong-type",
            "timeout_seconds = \"secret-value\"\n",
            "secret-value",
        ),
        ("non-string", "api_key = 123456\n", "123456"),
        ("unknown-key", "sk-live-secret = \"x\"\n", "sk-live-secret"),
        (
            "escaped-quote",
            "timeout_seconds = \"sk-\\\"secret\"\n",
            "sk-",
        ),
        ("table-header", "[sk-live-secret]\n", "sk-live-secret"),
    ];

    for (name, contents, forbidden) in cases {
        let path = temp.path().join(format!("{name}.toml"));
        write_file(&path, contents);

        let error = load_from(&path, |_| None).expect_err("malformed TOML must fail");
        let display = error.to_string();

        assert!(
            !display.contains(forbidden),
            "case `{name}` echoed the file contents: {display}"
        );
        assert!(
            display.contains(&path.display().to_string()),
            "case `{name}` must name the file: {display}"
        );
        assert!(
            display.contains("line") && display.contains("column"),
            "case `{name}` must report a location: {display}"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_repo_local_file_is_an_error_not_a_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new("config-unreadable");
    let (cwd, home) = layout(&temp);
    let repo = repo_config(&cwd);
    write_file(&repo, &config_text("repo"));
    write_file(&home_config(&home), &config_text("home"));

    let mut permissions = fs::metadata(&repo).expect("repo metadata").permissions();
    permissions.set_mode(0o000);
    fs::set_permissions(&repo, permissions).expect("chmod the repo file");

    // Root ignores mode bits, so the file stays readable and this assertion cannot apply.
    if fs::read_to_string(&repo).is_ok() {
        eprintln!("skipping unreadable-file assertion: running as root");
        return;
    }

    let resolved = resolve_path(None, &cwd, &home).expect("metadata still resolves the path");
    assert_eq!(resolved, repo, "the local file still wins on metadata");
    let error = load_from(&resolved, |_| None).expect_err("an unreadable file must fail");

    match error {
        Error::ConfigRead { path, .. } => assert_eq!(path, repo),
        other => panic!("unexpected error: {other}"),
    }

    // Restore permissions so the temp directory can always be cleaned up.
    let mut permissions = fs::metadata(&repo).expect("repo metadata").permissions();
    permissions.set_mode(0o600);
    let _ = fs::set_permissions(&repo, permissions);
}

#[test]
fn a_missing_home_without_any_config_file_is_a_hard_error() {
    // Isolated child process: the parent environment is untouched, and `HOME` is removed only
    // for the child, so this is parallel-safe.
    let temp = TempDir::new("config-no-home");
    let output = Command::new(env!("CARGO_BIN_EXE_readyourvid"))
        .arg("testvideo03")
        .current_dir(temp.path())
        .env_remove("HOME")
        .output()
        .expect("run readyourvid binary");

    assert!(!output.status.success(), "a missing HOME must be fatal");
    let message = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        message.contains("home directory") && message.contains("HOME"),
        "unexpected message: {message}"
    );
}

#[test]
fn a_repo_local_file_resolves_without_a_home_directory() {
    let temp = TempDir::new("config-no-home-local");
    let cwd = temp.path().join("cwd");
    fs::create_dir_all(&cwd).expect("create cwd");
    let repo = repo_config(&cwd);
    write_file(&repo, &config_text("repo"));
    let missing_home = temp.path().join("no-such-home");

    let resolved = resolve_path(None, &cwd, &missing_home).expect("repo-local needs no home");

    assert_eq!(resolved, repo);
}

#[test]
fn a_directory_named_readyourvid_toml_is_an_error_not_a_fallthrough() {
    let temp = TempDir::new("config-dir");
    let (cwd, home) = layout(&temp);
    let repo = repo_config(&cwd);
    fs::create_dir_all(&repo).expect("create directory named readyourvid.toml");
    write_file(&home_config(&home), &config_text("home"));

    let error = resolve_path(None, &cwd, &home).expect_err("a directory is not a config file");

    match error {
        Error::ConfigRead { path, .. } => assert_eq!(path, repo),
        other => panic!("unexpected error: {other}"),
    }
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// True when git reports `path` as ignored in the temp repository.
fn git_check_ignore(directory: &Path, path: &str) -> bool {
    let output = Command::new("git")
        .current_dir(directory)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["check-ignore", "--no-index", "--quiet", path])
        .output()
        .expect("run git check-ignore");
    match output.status.code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!(
            "git check-ignore failed for `{path}`: {other:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

#[test]
fn git_ignores_readyourvid_toml_at_any_depth_but_not_the_example() {
    if !git_available() {
        eprintln!("skipping git ignore test: git is not available");
        return;
    }

    // A throwaway repo under the system temp dir, never this repository's git state.
    let temp = TempDir::new("config-git-ignore");
    write_file(
        &temp.path().join(".gitignore"),
        include_str!("../.gitignore"),
    );
    write_file(&temp.path().join("readyourvid.toml"), "placeholder");
    write_file(&temp.path().join("sub/dir/readyourvid.toml"), "placeholder");
    write_file(
        &temp.path().join("readyourvid.opencode.toml"),
        "placeholder",
    );
    write_file(
        &temp.path().join("readyourvid.toml.auth.json"),
        "placeholder",
    );
    write_file(
        &temp.path().join("readyourvid.toml.auth.json.lock"),
        "placeholder",
    );
    write_file(
        &temp.path().join(".readyourvid.toml.123.0.tmp"),
        "placeholder",
    );
    write_file(
        &temp.path().join(".readyourvid.toml.auth.json.123.0.tmp"),
        "placeholder",
    );
    write_file(&temp.path().join("readyourvid.example.toml"), "placeholder");

    let init = Command::new("git")
        .current_dir(temp.path())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["init", "-q"])
        .output()
        .expect("run git init");
    assert!(
        init.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    assert!(
        git_check_ignore(temp.path(), "readyourvid.toml"),
        "repo-root readyourvid.toml must be ignored"
    );
    assert!(
        git_check_ignore(temp.path(), "sub/dir/readyourvid.toml"),
        "nested readyourvid.toml must be ignored"
    );
    assert!(
        git_check_ignore(temp.path(), "readyourvid.opencode.toml"),
        "named readyourvid profile config must be ignored"
    );
    assert!(
        git_check_ignore(temp.path(), "readyourvid.toml.auth.json"),
        "ChatGPT auth credential file must be ignored"
    );
    assert!(
        git_check_ignore(temp.path(), "readyourvid.toml.auth.json.lock"),
        "ChatGPT refresh lock file must be ignored"
    );
    assert!(
        git_check_ignore(temp.path(), ".readyourvid.toml.123.0.tmp"),
        "atomic config temp file must be ignored"
    );
    assert!(
        git_check_ignore(temp.path(), ".readyourvid.toml.auth.json.123.0.tmp"),
        "atomic auth temp file must be ignored"
    );
    assert!(
        !git_check_ignore(temp.path(), "readyourvid.example.toml"),
        "readyourvid.example.toml must remain tracked"
    );
}
