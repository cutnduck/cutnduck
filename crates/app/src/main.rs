//! Cut'n'Duck: the desktop app. The interface is the HTML in `ui/`; the audio work is done by
//! `cutnduck-engine`, reached through [`api::App::call`].

// no console window on Windows in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod crash;
#[cfg(debug_assertions)]
mod devbridge;
mod favapi;
mod lang;
mod mixapi;
mod msg;
mod projapi;
mod recapi;
mod trapi;
mod updates;

use std::sync::Arc;
use std::time::Duration;

use api::{App, Reply};
use lang::txt;
use serde_json::Value;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{Manager, State};

type Shared = Arc<App>;

async fn run(app: Shared, cmd: String, args: Value) -> Result<Reply, String> {
    if cmd != "log" {
        crash::note_command(&cmd);
    }
    // engine work may take seconds: keep it off the window's thread
    let name = cmd.clone();
    let r = tauri::async_runtime::spawn_blocking(move || app.call(&cmd, &args))
        .await
        .map_err(|_| {
            // a panic: its report is written already (see crash.rs)
            txt("err.internal")
        })
        .and_then(|r| r);
    if let Err(e) = &r {
        crash::log("ERROR", &format!("{name}: {e}"));
    }
    r
}

/// A call answered with JSON.
#[tauri::command]
async fn call(app: State<'_, Shared>, cmd: String, args: Value) -> Result<Value, String> {
    match run(app.inner().clone(), cmd, args).await? {
        Reply::Json(v) => Ok(v),
        Reply::Bytes(_) => Err("this command returns bytes: use call_bin".into()),
    }
}

/// A call answered with raw bytes (an ArrayBuffer in the interface).
#[tauri::command]
async fn call_bin(app: State<'_, Shared>, cmd: String, args: Value) -> Result<Response, String> {
    match run(app.inner().clone(), cmd, args).await? {
        Reply::Bytes(b) => Ok(Response::new(b)),
        Reply::Json(v) => Ok(Response::new(v.to_string().into_bytes())),
    }
}

/// Bytes sent by the interface; the command and a name come in the headers.
#[tauri::command]
async fn upload(app: State<'_, Shared>, request: Request<'_>) -> Result<Value, String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("expected raw bytes".into());
    };
    let header = |k: &str| {
        request
            .headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .map(percent_decode)
            .unwrap_or_default()
    };
    let (cmd, name, body) = (header("x-cmd"), header("x-name"), body.clone());
    let args = serde_json::from_str(&header("x-args")).unwrap_or(Value::Null);
    let app = app.inner().clone();
    tauri::async_runtime::spawn_blocking(move || app.upload(&cmd, &name, &body, &args))
        .await
        .map_err(|err| err.to_string())?
}

/// Header values are ASCII: the interface percent-encodes names (Polish letters).
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Native file dialogs, run here rather than from the interface so the test bridge can
/// use the same commands.
#[tauri::command]
async fn pick(
    window: tauri::Window,
    kind: String,
    name: Option<String>,
    dir: Option<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let mut d = window.dialog().file().set_parent(&window);
    if let Some(dir) = dir.filter(|d| std::path::Path::new(d).is_dir()) {
        d = d.set_directory(dir);
    }
    let audio = [
        "wav", "mp3", "ogg", "flac", "m4a", "aac", "opus", "WAV", "MP3",
    ];
    let picked = match kind.as_str() {
        "openAudio" => d
            .add_filter(txt("dialog.audio"), &audio)
            .blocking_pick_file(),
        "openAudioMany" => {
            let files = d
                .add_filter(txt("dialog.audio"), &audio)
                .blocking_pick_files()
                .unwrap_or_default();
            let paths: Vec<String> = files
                .into_iter()
                .filter_map(|f| f.into_path().ok())
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            return Ok(
                (!paths.is_empty()).then(|| serde_json::to_string(&paths).unwrap_or_default())
            );
        }
        "saveAudio" => d
            .set_file_name(name.unwrap_or_default())
            .add_filter("MP3", &["mp3"])
            .add_filter("WAV", &["wav"])
            .blocking_save_file(),
        "folder" => d.blocking_pick_folder(),
        "saveSettings" => d
            .set_file_name(name.unwrap_or_default())
            .add_filter(txt("set.fileName"), &["json"])
            .blocking_save_file(),
        "saveReport" => d
            .set_file_name(name.unwrap_or_default())
            .add_filter(txt("dialog.report"), &["zip"])
            .blocking_save_file(),
        "saveText" => d
            .set_file_name(name.unwrap_or_default())
            .add_filter(txt("dialog.text"), &["txt"])
            .blocking_save_file(),
        "openSettings" => d
            .add_filter(txt("set.fileName"), &["json"])
            .blocking_pick_file(),
        // a project is a folder; the dialog asks for its name
        "saveProject" => d
            .set_file_name(name.unwrap_or_default())
            .add_filter(
                txt("dialog.project"),
                &[cutnduck_engine::project::EXTENSION],
            )
            .blocking_save_file(),
        _ => return Err(format!("unknown dialog '{kind}'")),
    };
    Ok(picked
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned()))
}

/// Whether the window was maximized when the program was last closed, in the person's
/// settings folder.
fn window_file() -> std::path::PathBuf {
    cutnduck_engine::paths::config_dir().join("window.json")
}

fn was_maximized() -> bool {
    std::fs::read(window_file())
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["maximized"] == true)
}

fn remember_window(w: &tauri::Window) {
    // closed from the taskbar while minimized: that says nothing, the last answer stays
    if w.is_minimized().unwrap_or(false) {
        return;
    }
    let Ok(maximized) = w.is_maximized() else {
        return;
    };
    let file = window_file();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::json!({ "maximized": maximized }).to_string();
    if let Err(err) = std::fs::write(file, text) {
        crash::log("WARN", &format!("could not remember the window: {err}"));
    }
}

fn main() {
    crash::init();
    let mut context = tauri::generate_context!();
    let identifier = context.config().identifier.clone();
    // the window keeps its own files there from its first start on
    lang::init(dirs::data_local_dir().is_some_and(|d| d.join(&identifier).exists()));
    // set before the window is made, so it does not open small and then grow
    if let Some(w) = context.config_mut().app.windows.first_mut() {
        w.maximized = was_maximized();
    }
    let app: Shared = match App::new() {
        Ok(a) => Arc::new(a),
        Err(err) => {
            crash::log("ERROR", &format!("could not start: {err}"));
            eprintln!("Cut'n'Duck could not start: {err}");
            std::process::exit(1);
        }
    };
    {
        let app = app.clone();
        std::thread::Builder::new()
            .name("cutnduck-autosave".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    app.tick();
                }
            })
            .expect("cannot start autosave");
    }
    #[cfg(debug_assertions)]
    if let Ok(port) = std::env::var("CUTNDUCK_DEV_PORT") {
        devbridge::start(
            app.clone(),
            port.parse().expect("CUTNDUCK_DEV_PORT: a port number"),
        );
    }
    let exit_app = app.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            // the page finds its texts in window.LANG when it loads
            tauri::plugin::Builder::<_, ()>::new("lang")
                .js_init_script(lang::page_script())
                .build(),
        )
        .manage(app)
        .invoke_handler(tauri::generate_handler![call, call_bin, upload, pick])
        .on_window_event(|w, ev| {
            // closing with work that is not in a project or exported: say what happens to it
            if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
                remember_window(w);
                let app = w.state::<Shared>().inner().clone();
                if app
                    .call("canClose", &Value::Null)
                    .ok()
                    .and_then(|r| match r {
                        Reply::Json(v) => v.as_bool(),
                        _ => None,
                    })
                    == Some(true)
                {
                    return;
                }
                api.prevent_close();
                let w = w.clone();
                std::thread::spawn(move || {
                    use tauri_plugin_dialog::{
                        DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
                    };
                    let (keep, discard) = (txt("close"), txt("exit.discard"));
                    let answer = w
                        .dialog()
                        .message(txt("exit.message"))
                        .title(txt("exit.title"))
                        .kind(MessageDialogKind::Warning)
                        .buttons(MessageDialogButtons::YesNoCancelCustom(
                            keep.clone(),
                            discard.clone(),
                            txt("cancel"),
                        ))
                        .parent(&w)
                        .blocking_show_with_result();
                    let close = match &answer {
                        MessageDialogResult::Custom(b) if *b == keep => true,
                        MessageDialogResult::Yes => true,
                        MessageDialogResult::Custom(b) if *b == discard => {
                            app.discard_on_exit();
                            true
                        }
                        MessageDialogResult::No => {
                            app.discard_on_exit();
                            true
                        }
                        _ => false,
                    };
                    if close {
                        let _ = w.destroy();
                    }
                });
            }
        })
        .setup(|_a| {
            #[cfg(debug_assertions)]
            if let Some(w) = tauri::Manager::get_webview_window(_a, "main") {
                let _ = devbridge::WINDOW.set(w);
            }
            Ok(())
        })
        .build(context)
        .expect("Cut'n'Duck could not start")
        .run(move |_, ev| {
            if let tauri::RunEvent::Exit = ev {
                exit_app.shutdown();
            }
        });
}
