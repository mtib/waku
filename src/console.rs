//! The drop-down console: a second, much smaller window of this process.
//!
//! `waku console` asks the running Waku for it over a socket in
//! `$XDG_RUNTIME_DIR` and exits, so the compositor can bind that to a key or
//! seed a scratchpad with it. When no Waku runs, that same command becomes
//! Waku and opens the console next to its main window.
//!
//! The view lives in `src/app/console.rs`. This file owns the socket, the
//! window and the few things only Hyprland can do for us.

use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use gpui::{App, AppContext as _, Entity, TitlebarOptions, WindowHandle, WindowOptions};

use crate::app::{Console, Waku};
use crate::identity::APP_ID;

const REQUEST: &[u8] = b"console\n";
/// Points a test copy at a socket of its own.
const SOCKET_ENV: &str = "WAKU_CONSOLE_SOCKET";
const SCRATCHPAD: &str = "scratchpad";

/// What this process should do, decided before it starts a daemon.
pub enum Launch {
    /// A running Waku took the request; nothing left to do.
    Delivered,
    /// Another Waku runs but does not answer. Starting a second one would put
    /// two daemons on the same task database.
    Unreachable,
    Start {
        listener: Option<UnixListener>,
        open_console: bool,
    },
}

pub fn launch(arguments: impl IntoIterator<Item = String>) -> Launch {
    let open_console = arguments.into_iter().next().as_deref() == Some("console");
    let Some(path) = socket_path() else {
        return Launch::Start {
            listener: None,
            open_console,
        };
    };
    if open_console {
        if request(&path) {
            return Launch::Delivered;
        }
        if std::env::var_os(SOCKET_ENV).is_none() && another_waku_runs() {
            return Launch::Unreachable;
        }
        // The console was asked for from its scratchpad, where the main
        // window would otherwise land too.
        hyprland(&hide_script());
    }
    Launch::Start {
        listener: listen(&path),
        open_console,
    }
}

fn socket_path() -> Option<PathBuf> {
    std::env::var_os(SOCKET_ENV)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(dirs::runtime_dir()?.join(format!("{APP_ID}.console.sock"))))
}

fn request(path: &Path) -> bool {
    UnixStream::connect(path).is_ok_and(|mut stream| stream.write_all(REQUEST).is_ok())
}

/// Claim the socket, replacing one a crashed Waku left behind but never one
/// that still answers.
fn listen(path: &Path) -> Option<UnixListener> {
    let bound = match UnixListener::bind(path) {
        Err(error) if error.kind() == ErrorKind::AddrInUse => {
            if UnixStream::connect(path).is_ok() {
                return None;
            }
            std::fs::remove_file(path).and_then(|()| UnixListener::bind(path))
        }
        bound => bound,
    };
    bound
        .inspect_err(|error| eprintln!("the console socket is unavailable: {error}"))
        .ok()
}

fn another_waku_runs() -> bool {
    let own = std::process::id().to_string();
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return false;
    };
    processes.flatten().any(|process| {
        process.file_name().to_string_lossy() != own
            && std::fs::read_to_string(process.path().join("comm"))
                .is_ok_and(|name| name.trim() == "waku")
    })
}

/// Said on the desktop too: a key binding has no terminal to print to.
pub fn report_unreachable() {
    let message = "The running Waku has no console yet. Restart Waku to get it.";
    eprintln!("{message}");
    let _ = Command::new("notify-send").args(["Waku", message]).status();
}

/// Serve console requests for the life of the app.
pub fn serve(
    listener: Option<UnixListener>,
    open_console: bool,
    main: WindowHandle<Waku>,
    cx: &mut App,
) {
    let (requests, received) = smol::channel::unbounded::<()>();
    if open_console {
        let _ = requests.try_send(());
    }
    if let Some(listener) = listener {
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let mut message = [0_u8; REQUEST.len()];
                if stream.read_exact(&mut message).is_ok()
                    && message == REQUEST
                    && requests.try_send(()).is_err()
                {
                    break;
                }
            }
        });
    }
    cx.spawn(async move |cx| {
        while received.recv().await.is_ok() {
            cx.update(|cx| {
                if let Ok(waku) = main.entity(cx) {
                    open(waku, cx);
                }
            });
        }
    })
    .detach();
}

fn open(waku: Entity<Waku>, cx: &mut App) {
    if let Some(console) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Console>())
    {
        let _ = console.update(cx, |console, window, cx| console.focus_prompt(window, cx));
        return;
    }
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Waku console".into()),
            ..Default::default()
        }),
        app_id: Some(format!("{APP_ID}.console")),
        ..Default::default()
    };
    if let Err(error) = cx.open_window(options, |window, cx| {
        cx.new(|cx| Console::new(waku, window, cx))
    }) {
        eprintln!("could not open the console: {error:#}");
    }
}

/// Closing the main window ends Waku; the console alone does not keep it up.
pub fn only_consoles_left(cx: &App) -> bool {
    cx.windows()
        .into_iter()
        .all(|window| window.downcast::<Console>().is_some())
}

fn hide_script() -> String {
    format!(
        "local open = hl.get_active_special_workspace() \
         if open and open.name == \"special:{SCRATCHPAD}\" then \
         hl.dispatch(hl.dsp.workspace.toggle_special(\"{SCRATCHPAD}\")) end"
    )
}

/// Slide the scratchpad away.
pub fn hide(cx: &App) {
    run_in_background(hide_script(), cx);
}

/// Slide the scratchpad away and go to the main window, wherever it is.
pub fn show_main_window(cx: &App) {
    let class = APP_ID.replace('.', "[.]");
    run_in_background(
        format!(
            "{} hl.dispatch(hl.dsp.focus({{ window = \"class:^({class})$\" }}))",
            hide_script()
        ),
        cx,
    );
}

fn run_in_background(script: String, cx: &App) {
    cx.background_executor()
        .spawn(async move { hyprland(&script) })
        .detach();
}

fn hyprland(script: &str) {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    if let Err(error) = Command::new("hyprctl").args(["eval", script]).output() {
        eprintln!("could not reach Hyprland: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reaches_the_listener_and_a_stale_socket_is_replaced() {
        let path = std::env::temp_dir().join(format!("waku-console-{}", uuid::Uuid::new_v4()));
        assert!(!request(&path));

        let listener = listen(&path).expect("a free path binds");
        assert!(request(&path));
        let (mut stream, _) = listener.accept().unwrap();
        let mut message = Vec::new();
        stream.read_to_end(&mut message).unwrap();
        assert_eq!(message, REQUEST);

        assert!(listen(&path).is_none(), "a live socket is never taken over");
        drop(listener);
        assert!(!request(&path));
        assert!(listen(&path).is_some(), "a dead socket is replaced");
        std::fs::remove_file(&path).unwrap();
    }
}
