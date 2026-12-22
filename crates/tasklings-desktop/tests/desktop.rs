//! The shell without a window (`--print-url`): from a Dock-like
//! environment, onto a daemon that is already running, and after the daemon
//! restarts. Uses the `tasklings` binary built beside it, as the bundle does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const DESKTOP: &str = env!("CARGO_BIN_EXE_tasklings-desktop");

/// The CLI the shell runs: next to the shell, as in the app bundle.
fn cli() -> PathBuf {
    let cli = Path::new(DESKTOP).with_file_name("tasklings");
    assert!(
        cli.is_file(),
        "{} is missing: build the workspace (`cargo test` at the root does)",
        cli.display()
    );
    cli
}

/// A Tasklings home for one test, stopped and cleared when dropped. Short:
/// unix socket paths are limited to 104 bytes.
struct Home(PathBuf);

impl Home {
    fn new(test: &str) -> Home {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("s-{test}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // It's also the user's HOME for the shell and daemon (never the real
        // one): a login profile that finds tmux and git where this test
        // does, as a user's own startup files would. An empty `.zshrc`, so
        // zsh never offers its new-user setup.
        let profile = format!("export PATH=\"{}:$PATH\"\n", tool_dirs());
        for file in [".zprofile", ".bash_profile", ".profile"] {
            fs::write(dir.join(file), &profile).unwrap();
        }
        for file in [".zshrc", ".zshenv", ".bashrc"] {
            fs::write(dir.join(file), "").unwrap();
        }
        Home(dir)
    }

    /// The shell, started the way the Dock starts apps: no environment but
    /// the user's home and shell, and the system's bare PATH.
    fn launch(&self) -> Output {
        self.launch_from(Path::new(DESKTOP))
    }

    fn launch_from(&self, desktop: &Path) -> Output {
        Command::new(desktop)
            .arg("--print-url")
            .env_clear()
            .env("HOME", &self.0)
            .env(
                "SHELL",
                std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()),
            )
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TASKLINGS_HOME", &self.0)
            .env("TASKLINGS_CLAUDE_BIN", "/bin/cat")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn url(&self) -> String {
        let out = self.launch();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// The CLI with this test's environment (and the bare PATH, so it can
    /// only use the daemon that's running, never find tools on its own).
    fn rpc(&self, method: &str, params: &str) -> Value {
        let out = Command::new(cli())
            .args(["rpc", method, params])
            .env("TASKLINGS_HOME", &self.0)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn daemon_pid(&self) -> u64 {
        let text = fs::read_to_string(self.0.join("daemon.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["pid"]
            .as_u64()
            .unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = Command::new(cli())
            .arg("stop")
            .env("TASKLINGS_HOME", &self.0)
            .output();
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(self.0.join("tmux.sock"))
            .arg("kill-server")
            .stderr(Stdio::null())
            .status();
    }
}

/// Where this test's environment finds tmux and git, for the scratch
/// HOME's login profile.
fn tool_dirs() -> String {
    ["tmux", "git"]
        .iter()
        .filter_map(|tool| {
            let out = Command::new("/bin/sh")
                .args(["-c", &format!("command -v {tool}")])
                .output()
                .ok()?;
            let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            Path::new(&path).parent().map(|p| p.display().to_string())
        })
        .collect::<Vec<_>>()
        .join(":")
}

/// Whether tmux is here at all.
fn shell_has_tmux() -> bool {
    Command::new("/bin/sh")
        .args(["-c", "command -v tmux"])
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn launched_like_from_the_dock_the_daemon_still_finds_the_users_tools() {
    if !shell_has_tmux() {
        eprintln!("skipped: the login shell doesn't find tmux here");
        return;
    }
    let home = Home::new("dock");
    let url = home.url();
    assert!(
        url.starts_with("http://127.0.0.1:") && url.contains("/#t="),
        "{url}"
    );
    // The daemon the shell started opens a terminal: it found tmux through
    // the user's PATH, not the Dock's.
    let opened = home.rpc(
        "session.open",
        &format!("{{\"cwd\":{:?}}}", home.0.display().to_string()),
    );
    assert!(opened["id"].is_string(), "{opened}");
}

#[test]
fn an_already_running_daemon_is_used_as_it_is() {
    let home = Home::new("attach");
    let first = home.url();
    let pid = home.daemon_pid();
    assert_eq!(home.url(), first);
    assert_eq!(home.daemon_pid(), pid);
}

#[test]
fn after_the_daemon_restarts_the_shell_finds_its_new_address() {
    let home = Home::new("restart");
    let before = home.url();
    let stopped = Command::new(cli())
        .arg("stop")
        .env("TASKLINGS_HOME", &home.0)
        .output()
        .unwrap();
    assert!(stopped.status.success());
    let after = home.url();
    assert_ne!(after, before, "a new daemon has a new token");
}

/// A stand-in for the user's shell: prints PATH (with the real tmux's
/// directory) and a locale between the marks, then leaves a background job
/// holding its output, as some startup files do.
fn fake_shell(home: &Home) -> PathBuf {
    let tmux = Command::new("/bin/sh")
        .args(["-c", "command -v tmux"])
        .output()
        .unwrap();
    let tmux_dir = Path::new(String::from_utf8_lossy(&tmux.stdout).trim())
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let shell = home.0.join("fake-shell");
    fs::write(
        &shell,
        format!(
            "#!/bin/sh\necho 'Welcome to a chatty shell'\nprintf '\\n__TASKLINGS_ENV__{tmux_dir}:/usr/bin:/bin__TASKLINGS_ENV__fr_FR.UTF-8__TASKLINGS_ENV__\\n'\nsleep 30 &\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    shell
}

#[test]
fn a_shell_that_lingers_doesnt_hold_up_the_app_and_its_locale_reaches_the_daemon() {
    let home = Home::new("linger");
    let shell = fake_shell(&home);
    let started = std::time::Instant::now();
    let out = Command::new(DESKTOP)
        .arg("--print-url")
        .env_clear()
        .env("HOME", &home.0)
        .env("SHELL", &shell)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("TASKLINGS_HOME", &home.0)
        .env("TASKLINGS_CLAUDE_BIN", "/bin/cat")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(8),
        "took {:?}",
        started.elapsed()
    );
    // The daemon has the shell's locale and PATH.
    let env = Command::new("ps")
        .args(["-E", "-o", "command=", "-p", &home.daemon_pid().to_string()])
        .output()
        .unwrap();
    let env = String::from_utf8_lossy(&env.stdout);
    assert!(env.contains("LANG=fr_FR.UTF-8"), "{env}");
    let opened = home.rpc(
        "session.open",
        &format!("{{\"cwd\":{:?}}}", home.0.display().to_string()),
    );
    assert!(opened["id"].is_string(), "{opened}");
}

/// macOS runs a downloaded app that was never moved from a temporary mount.
/// Nothing may start there: the hooks would point into it.
#[test]
fn an_app_that_was_never_moved_asks_to_be_and_starts_nothing() {
    let home = Home::new("moved");
    let mount = home
        .0
        .join("AppTranslocation/1A2B/d/Tasklings.app/Contents/MacOS");
    fs::create_dir_all(&mount).unwrap();
    let desktop = mount.join("tasklings-desktop");
    fs::copy(DESKTOP, &desktop).unwrap();
    fs::copy(cli(), mount.join("tasklings")).unwrap();

    let out = home.launch_from(&desktop);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("Applications folder"), "{stderr}");
    assert!(!home.0.join("daemon.json").exists());
    assert!(!home.0.join("bin").exists());
}
