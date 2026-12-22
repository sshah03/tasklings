//! The Tasklings desktop shell: one window onto the daemon's web client. It
//! holds no product state. It asks the `tasklings` binary bundled beside it
//! (`tasklings open --print`) for the page's address, which finds, starts or
//! replaces the daemon through the same tested path as the CLI, and loads
//! it. The page asks it to `reconnect` when it has no daemon (an upgrade or a
//! restart replaced it, or a reload dropped the token), and the shell finds
//! the address again. When that fails, its own loading page says why and
//! offers Try again.
//!
//! An app started from the Dock gets a bare PATH and no locale, so the
//! daemon it starts couldn't find `claude`, `tmux` or `gh`. The shell takes
//! PATH and LANG from the user's own interactive login shell instead, after
//! the window is up.
//!
//! Quitting (Cmd+Q or the window's close button) asks the page first: the
//! terminals it hosts outlive the app, so it offers to close them. A second
//! Cmd+Q while it asks quits at once, so a stuck page can't keep the app
//! open.
//!
//! `tasklings-desktop --print-url` does all of that without a window, for
//! tests and for checking a Dock-like environment by hand.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, bail};
use tauri::menu::{Menu, MenuItem, MenuItemKind};
use tauri::{Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_notification::NotificationExt;

/// How long the user's shell may take to tell its environment, all told,
/// before the shell gives up on it and uses the usual places.
const SHELL_LIMIT: Duration = Duration::from_secs(10);

/// The most of the shell's output read while looking for the marks.
const SHELL_OUTPUT_CAP: usize = 4 * 1024 * 1024;

/// Brackets each value in the shell's output, which may also carry whatever
/// its startup files print.
const MARK: &str = "__TASKLINGS_ENV__";

/// Directories where `claude`, `tmux` and `gh` usually live, added when the
/// user's shell can't be asked.
const USUAL_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "~/.local/bin"];

/// A UTF-8 locale for when the user's shell sets none.
const FALLBACK_LANG: &str = "en_US.UTF-8";

/// The longest notification title and body passed on: a notification is a
/// nudge, the page has the rest.
const TITLE_MAX: usize = 120;
const BODY_MAX: usize = 400;

/// macOS runs a downloaded app that was never moved from a temporary mount
/// under this folder. The hooks that check a run's commands would point into
/// it, and it goes away.
const TRANSLOCATED: &str = "AppTranslocation";

/// The app's own page (`loading/index.html`).
const OWN_PAGE: &str = "tauri://localhost/index.html";

/// The app menu's Quit, ours rather than macOS's, which would end the app
/// without asking the page.
const QUIT: &str = "quit";

/// Run in the page when the user quits: the daemon's page asks about open
/// terminals (`tasklingsQuit`); any other page, the app's own included,
/// just quits.
const ASK_PAGE: &str = "window.tasklingsQuit ? window.tasklingsQuit() : window.__TAURI__.core.invoke('quit', { go: true })";

/// The daemon's origin once known: the window may show it and the app's own
/// page, and nothing else (other links open in the browser).
struct Shell {
    origin: Mutex<Option<String>>,
    /// PATH and LANG from the user's shell, asked once.
    env: OnceLock<UserEnv>,
    /// The page is asking whether to quit.
    asking: AtomicBool,
}

/// What the daemon needs from the user's environment.
#[derive(Debug, Clone)]
struct UserEnv {
    path: String,
    lang: String,
}

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--print-url") {
        return match address(&user_env()) {
            Ok(url) => {
                println!("{url}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("tasklings-desktop: {err:#}");
                ExitCode::FAILURE
            }
        };
    }
    let result = tauri::Builder::default()
        .manage(Shell {
            origin: Mutex::new(None),
            env: OnceLock::new(),
            asking: AtomicBool::new(false),
        })
        .plugin(tauri_plugin_notification::init())
        .menu(own_menu)
        .on_menu_event(|app, event| {
            if event.id() == QUIT {
                ask_to_quit(app);
            }
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                ask_to_quit(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![reconnect, notify, attention, quit])
        .setup(|app| {
            let handle = app.handle().clone();
            let window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("Tasklings")
                    .inner_size(1280.0, 820.0)
                    .min_inner_size(720.0, 480.0)
                    .on_navigation(move |url| allowed(&handle, url));
            // The page draws its own 40px title bar (and drag region); the
            // window controls sit over its left end, centred in it.
            #[cfg(target_os = "macos")]
            let window = window
                .title_bar_style(tauri::TitleBarStyle::Overlay)
                .hidden_title(true)
                .traffic_light_position(tauri::LogicalPosition::new(16.0, 20.0));
            window.build()?;
            connect(app.handle().clone());
            Ok(())
        })
        .run(tauri::generate_context!());
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tasklings-desktop: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Called by the page when it has no daemon, and by the app's own page's
/// Try again: find it again.
#[tauri::command]
fn reconnect(app: tauri::AppHandle) {
    connect(app);
}

/// Tells the user something needs them (a run waiting for approval, a
/// terminal waiting at a prompt), as a notification, unless the window is in
/// front: then the page itself shows it.
#[tauri::command]
fn notify(app: tauri::AppHandle, title: String, body: String) {
    let focused = app
        .get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    if focused {
        return;
    }
    let shown = app
        .notification()
        .builder()
        .title(clip(&title, TITLE_MAX))
        .body(clip(&body, BODY_MAX))
        .show();
    if let Err(err) = shown {
        eprintln!("tasklings-desktop: notifying: {err:#}");
    }
}

/// How many things wait for the user, on the Dock icon (none: no badge).
#[tauri::command]
fn attention(app: tauri::AppHandle, count: u32) {
    if let Some(window) = app.get_webview_window("main") {
        let badge = (count > 0).then_some(i64::from(count));
        if let Err(err) = window.set_badge_count(badge) {
            eprintln!("tasklings-desktop: badging: {err:#}");
        }
    }
}

/// The page's answer to quitting: quit, or (cancelled) stay open and ask
/// again next time.
#[tauri::command]
fn quit(app: tauri::AppHandle, go: bool) {
    if go {
        app.exit(0);
    } else {
        app.state::<Shell>().asking.store(false, Ordering::SeqCst);
    }
}

/// Asks the page whether to quit; asked again while it's asking, quits.
fn ask_to_quit(app: &tauri::AppHandle) {
    if app.state::<Shell>().asking.swap(true, Ordering::SeqCst) {
        app.exit(0);
        return;
    }
    let asked = app.get_webview_window("main").map(|w| w.eval(ASK_PAGE));
    if !matches!(asked, Some(Ok(()))) {
        app.exit(0);
    }
}

/// Tauri's standard menus with our Quit in place of macOS's (the app menu's
/// last item), keeping Cmd+Q.
fn own_menu(app: &tauri::AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::default(app)?;
    #[cfg(target_os = "macos")]
    if let Some(MenuItemKind::Submenu(app_menu)) = menu.items()?.into_iter().next() {
        let last = app_menu.items()?.pop();
        let standard_quit = matches!(&last, Some(MenuItemKind::Predefined(item)) if item.text()?.starts_with("Quit"));
        assert!(standard_quit, "the app menu ends with Quit");
        app_menu.remove(&last.expect("checked"))?;
        app_menu.append(&MenuItem::with_id(
            app,
            QUIT,
            "Quit Tasklings",
            true,
            Some("CmdOrCtrl+Q"),
        )?)?;
    }
    Ok(menu)
}

/// `text` cut to at most `max` characters, marked when cut.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/// Finds or starts the daemon off the main thread (asking the user's shell
/// and starting the daemon can take seconds), then shows its page, or the
/// app's own page with the reason.
fn connect(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        let shell = app.state::<Shell>();
        let env = shell.env.get_or_init(user_env).clone();
        let found = address(&env).and_then(|url| {
            let mut url = Url::parse(&url).context("the daemon's address")?;
            *shell.origin.lock().expect("origin lock") = Some(url.origin().ascii_serialization());
            // A fresh query each time: the same address as before (a reload
            // of a daemon that didn't change) must still load the page again.
            url.set_query(Some(&format!("r={}", now_ms())));
            Ok(url)
        });
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let target = found.unwrap_or_else(|err| {
            let mut page = Url::parse(OWN_PAGE).expect("the app's own page is a URL");
            // A fresh query, so a second failure reloads the page too (a
            // fragment-only change wouldn't).
            page.set_query(Some(&format!("r={}", now_ms())));
            page.set_fragment(Some(&format!("Tasklings couldn't start: {err:#}")));
            page
        });
        if let Err(err) = window.navigate(target) {
            eprintln!("tasklings-desktop: {err:#}");
        }
    });
}

/// Whether the window may go to `url`: the app's own page, or the daemon's
/// origin. Anything else (a pull request's link) opens in the user's browser
/// instead.
fn allowed(app: &tauri::AppHandle, url: &Url) -> bool {
    let origin = url.origin().ascii_serialization();
    let daemon = app
        .state::<Shell>()
        .origin
        .lock()
        .expect("origin lock")
        .as_deref()
        == Some(origin.as_str());
    let own = url.scheme() == "tauri" && url.host_str() == Some("localhost");
    if daemon || own {
        return true;
    }
    if matches!(url.scheme(), "https" | "http") {
        let _ = Command::new("/usr/bin/open").arg(url.as_str()).status();
    }
    false
}

/// The page's address, from the bundled `tasklings` (beside this binary, as
/// the bundle and `cargo build` both place it), run with the user's PATH and
/// locale.
fn address(env: &UserEnv) -> anyhow::Result<String> {
    let exe = std::env::current_exe().context("finding this app")?;
    if exe.components().any(|c| c.as_os_str() == TRANSLOCATED) {
        bail!(
            "Tasklings has to be in your Applications folder first.\n\
             Quit it, drag it there in Finder, then open it again."
        );
    }
    let cli = exe.with_file_name("tasklings");
    if !cli.is_file() {
        bail!("{} is missing; reinstall Tasklings", cli.display());
    }
    let out = Command::new(&cli)
        .args(["open", "--print"])
        .env("PATH", &env.path)
        .env("LANG", &env.lang)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running {}", cli.display()))?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let parsed = Url::parse(&url).with_context(|| format!("tasklings printed {url:?}"))?;
    if parsed.scheme() != "http"
        || parsed.host_str() != Some("127.0.0.1")
        || parsed.port().is_none()
    {
        bail!("tasklings printed {url:?}, not the page's address");
    }
    Ok(url)
}

/// PATH and LANG as the user's interactive login shell sets them up (where
/// their terminal finds `claude`), else this process's PATH plus the usual
/// directories and a UTF-8 locale.
fn user_env() -> UserEnv {
    let current = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    match shell_env() {
        Ok((path, lang)) => UserEnv {
            path,
            lang: lang
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| FALLBACK_LANG.into()),
        },
        Err(err) => {
            eprintln!(
                "tasklings-desktop: couldn't ask your shell for its PATH ({err:#}); using the usual places"
            );
            let home = std::env::var("HOME").unwrap_or_default();
            let mut dirs: Vec<String> = USUAL_DIRS.iter().map(|d| d.replace('~', &home)).collect();
            dirs.push(current);
            UserEnv {
                path: dirs.join(":"),
                lang: std::env::var("LANG").unwrap_or_else(|_| FALLBACK_LANG.into()),
            }
        }
    }
}

/// Asks `$SHELL -i -l -c` for PATH and LANG. The output is read as it comes
/// (a chatty startup can't fill the pipe) and the deadline covers all of it:
/// a background job the startup files leave holding the output can't keep
/// the shell waiting.
fn shell_env() -> anyhow::Result<(String, Option<String>)> {
    let shell = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| "/bin/zsh".into());
    let script = format!("printf '\\n{MARK}%s{MARK}%s{MARK}\\n' \"$PATH\" \"${{LANG:-}}\"");
    let mut child = Command::new(&shell)
        .args(["-i", "-l", "-c", &script])
        // Lets a user's startup files skip what a window app doesn't need.
        .env("TASKLINGS_RESOLVING_ENV", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("starting {}", shell.display()))?;
    let mut stdout = child.stdout.take().expect("piped");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 || seen.len() > SHELL_OUTPUT_CAP {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
            // Done as soon as the values are complete.
            if let Some(found) = marked(&String::from_utf8_lossy(&seen)) {
                let _ = tx.send(found);
                return;
            }
        }
    });
    let found = rx.recv_timeout(SHELL_LIMIT);
    // Whatever the shell is still doing isn't needed.
    let _ = child.kill();
    let _ = child.wait();
    found.map_err(|_| {
        anyhow::anyhow!(
            "{} didn't tell its PATH within {} s",
            shell.display(),
            SHELL_LIMIT.as_secs()
        )
    })
}

/// PATH and LANG between the marks, once both are there.
fn marked(text: &str) -> Option<(String, Option<String>)> {
    let start = text.find(MARK)? + MARK.len();
    let rest = &text[start..];
    let path_end = rest.find(MARK)?;
    let after = &rest[path_end + MARK.len()..];
    let lang_end = after.find(MARK)?;
    let path = rest[..path_end].trim();
    let lang = after[..lang_end].trim();
    (path.contains('/') && !path.contains('\n'))
        .then(|| (path.to_owned(), (!lang.is_empty()).then(|| lang.to_owned())))
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock is after 1970")
        .as_millis()
}

#[cfg(test)]
mod tests {
    use super::{MARK, clip, marked};

    #[test]
    fn long_notification_text_is_cut_and_marked() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("exactly10!", 10), "exactly10!");
        assert_eq!(clip("café au lait, please", 6), "café …");
    }

    #[test]
    fn finds_the_values_among_whatever_the_shell_prints() {
        let printed = format!(
            "Welcome!\nnvm: using node 22\n\n{MARK}/opt/homebrew/bin:/usr/bin{MARK}en_GB.UTF-8{MARK}\n"
        );
        assert_eq!(
            marked(&printed),
            Some((
                "/opt/homebrew/bin:/usr/bin".into(),
                Some("en_GB.UTF-8".into())
            ))
        );
        let no_lang = format!("{MARK}/usr/bin{MARK}{MARK}");
        assert_eq!(marked(&no_lang), Some(("/usr/bin".into(), None)));
        assert_eq!(marked("no marks at all"), None);
        assert_eq!(marked(&format!("{MARK}/usr/bin{MARK}incomplete")), None);
    }
}
