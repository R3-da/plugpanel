//! Plugpanel desktop app.
//!
//! A menu bar (tray) icon with one sub-menu per installed harness: its
//! providers, the current one ticked, a click switches it, exactly like
//! `plugpanel use`. "Open routing page" shows plugpanel's drag-to-link page in a
//! native window. The page's server runs inside this process on a private
//! port with its own token, so there is no separate `plugpanel ui` to keep
//! up to date.

// No console window next to the tray icon on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use plugpanel::catalog::{self, Catalog, EFFORT_LEVELS};
use plugpanel::tools::{self, which_harness};
use plugpanel::util::{realpath, which_any};
use serde_json::Value;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindowBuilder, Wry};

const TRAY_ID: &str = "plugpanel";
const WINDOW: &str = "routing";
/// How often the menu re-reads every harness's config (a CLI switch, or an
/// edit by hand, shows up without reopening the app).
const REFRESH: Duration = Duration::from_secs(20);

/// One harness as the menu shows it.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    id: String,
    label: String,
    installed: bool,
    current: Option<String>,
    detail: String,
    current_model: Option<String>,
    current_effort: Option<String>,
    model_options: Vec<(String, String)>,
    providers: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    entries: Vec<Entry>,
    error: Option<String>,
    update: Option<PathBuf>,
}

fn provider_label(catalog: &Catalog, provider: &str) -> String {
    catalog.provider(provider).get("label").and_then(Value::as_str).unwrap_or(provider).to_string()
}

/// Read every harness's state. Runs off the main thread: Hermes's status
/// alone takes two CLI calls.
fn snapshot() -> Snapshot {
    let update = newer_build();
    let catalog = match Catalog::load(None) {
        Ok(catalog) => catalog,
        Err(error) => return Snapshot { entries: Vec::new(), error: Some(error.0), update },
    };
    let mut entries = Vec::new();
    for name in tools::configured(&catalog) {
        let Ok(tool) = tools::get(&catalog, name) else { continue };
        let installed = which_harness(&tool).is_some();
        let (current, detail) = if installed {
            match tool.status() {
                Ok(status) => (status.provider, status.detail),
                Err(error) => (None, error.0),
            }
        } else {
            (None, "not installed".into())
        };
        let providers = catalog
            .tool_providers(name)
            .map(|p| p.keys().map(|k| (k.clone(), provider_label(&catalog, k))).collect())
            .unwrap_or_default();
        let (current_model, current_effort, model_options) = if let Some(provider) = current.as_deref() {
            let link_spec = catalog.tool_providers(name).ok().and_then(|p| p.get(provider));
            let model = link_spec
                .and_then(|s| s.get("model"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let effort = link_spec.and_then(Value::as_object).and_then(catalog::effort_of);
            let options = tools::model_options(&catalog, name, provider)
                .into_iter()
                .take(30)
                .map(|o| (o.id, o.label))
                .collect();
            (model, effort, options)
        } else {
            (None, None, Vec::new())
        };
        entries.push(Entry {
            id: name.to_string(),
            label: tool.label(),
            installed,
            current,
            detail,
            current_model,
            current_effort,
            model_options,
            providers,
        });
    }
    Snapshot { entries, error: None, update }
}

fn build_menu(app: &AppHandle, snap: &Snapshot) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    if let Some(error) = &snap.error {
        menu.append(&MenuItem::with_id(
            app,
            "error",
            format!("Catalog error: {error}"),
            false,
            None::<&str>,
        )?)?;
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    for entry in &snap.entries {
        let current_label = entry
            .current
            .as_ref()
            .and_then(|c| entry.providers.iter().find(|(k, _)| k == c).map(|(_, l)| l.clone()));
        let title = match (&current_label, entry.installed) {
            (_, false) => format!("{} — not installed", entry.label),
            (Some(label), true) => format!("{} — {label}", entry.label),
            (None, true) => format!("{} — {}", entry.label, entry.detail),
        };
        let mut items: Vec<Box<dyn IsMenuItem<Wry>>> = Vec::new();
        if entry.installed {
            let status_text = match &entry.current_effort {
                Some(effort) => format!("{} · effort: {effort}", entry.detail),
                None => entry.detail.clone(),
            };
            items.push(Box::new(MenuItem::with_id(
                app,
                format!("detail:{}", entry.id),
                status_text,
                false,
                None::<&str>,
            )?));
            items.push(Box::new(PredefinedMenuItem::separator(app)?));
            for (provider, label) in &entry.providers {
                let checked = entry.current.as_deref() == Some(provider.as_str());
                items.push(Box::new(CheckMenuItem::with_id(
                    app,
                    format!("use:{}:{provider}", entry.id),
                    label,
                    true,
                    checked,
                    None::<&str>,
                )?));
            }
            if let Some(provider) = &entry.current {
                items.push(Box::new(PredefinedMenuItem::separator(app)?));
                // Model submenu
                let mut model_items: Vec<Box<dyn IsMenuItem<Wry>>> = Vec::new();
                for (id, label) in &entry.model_options {
                    let checked = entry.current_model.as_deref() == Some(id.as_str());
                    let text = if label != id { format!("{label} ({id})") } else { id.clone() };
                    model_items.push(Box::new(CheckMenuItem::with_id(
                        app,
                        format!("model:{}:{provider}:{id}", entry.id),
                        text,
                        true,
                        checked,
                        None::<&str>,
                    )?));
                }
                if !model_items.is_empty() {
                    model_items.push(Box::new(PredefinedMenuItem::separator(app)?));
                }
                model_items.push(Box::new(MenuItem::with_id(
                    app,
                    format!("model:{}:{provider}:__reset", entry.id),
                    "Reset to catalog default",
                    true,
                    None::<&str>,
                )?));
                let model_refs: Vec<&dyn IsMenuItem<Wry>> = model_items.iter().map(|i| i.as_ref()).collect();
                let model_title = match &entry.current_model {
                    Some(m) => format!("Model — {m}"),
                    None => "Model — default".into(),
                };
                items.push(Box::new(Submenu::with_items(app, model_title, true, &model_refs)?));

                // Effort submenu
                let mut effort_items: Vec<Box<dyn IsMenuItem<Wry>>> = Vec::new();
                effort_items.push(Box::new(CheckMenuItem::with_id(
                    app,
                    format!("effort:{}:{provider}:__reset", entry.id),
                    "Default",
                    true,
                    entry.current_effort.is_none(),
                    None::<&str>,
                )?));
                for level in EFFORT_LEVELS {
                    effort_items.push(Box::new(CheckMenuItem::with_id(
                        app,
                        format!("effort:{}:{provider}:{level}", entry.id),
                        level,
                        true,
                        entry.current_effort.as_deref() == Some(level),
                        None::<&str>,
                    )?));
                }
                let effort_refs: Vec<&dyn IsMenuItem<Wry>> =
                    effort_items.iter().map(|i| i.as_ref()).collect();
                let effort_title = match &entry.current_effort {
                    Some(e) => format!("Effort — {e}"),
                    None => "Effort — default".into(),
                };
                items.push(Box::new(Submenu::with_items(app, effort_title, true, &effort_refs)?));
                items.push(Box::new(MenuItem::with_id(
                    app,
                    format!("copy:{}:{provider}", entry.id),
                    format!("Copy `plugpanel run {} {provider}`", entry.id),
                    true,
                    None::<&str>,
                )?));
            }
        }
        let refs: Vec<&dyn IsMenuItem<Wry>> = items.iter().map(|i| i.as_ref()).collect();
        menu.append(&Submenu::with_items(app, title, entry.installed, &refs)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "refresh", "Refresh status", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "open", "Open routing page…", true, None::<&str>)?)?;
    if snap.update.is_some() {
        menu.append(&MenuItem::with_id(
            app,
            "update",
            "plugpanel was updated: restart to use it",
            true,
            None::<&str>,
        )?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "quit", "Quit Plugpanel", true, None::<&str>)?)?;
    Ok(menu)
}

/// Re-read the harnesses in the background, then rebuild the menu on the
/// main thread if anything changed.
fn refresh(app: &AppHandle, last: Arc<Mutex<Option<Snapshot>>>) {
    let app = app.clone();
    thread::spawn(move || {
        let snap = snapshot();
        {
            let mut last = last.lock().unwrap();
            if last.as_ref() == Some(&snap) {
                return;
            }
            *last = Some(snap.clone());
        }
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let (Some(tray), Ok(menu)) = (handle.tray_by_id(TRAY_ID), build_menu(&handle, &snap)) {
                let _ = tray.set_menu(Some(menu));
                let summary: Vec<String> = snap
                    .entries
                    .iter()
                    .filter(|e| e.installed)
                    .map(|e| format!("{}: {}", e.label, e.current.as_deref().unwrap_or("?")))
                    .collect();
                let _ = tray.set_tooltip(Some(format!("Plugpanel\n{}", summary.join("\n"))));
            }
        });
    });
}

/// The tray glyph: black on transparent. macOS treats it as a template and
/// recolours it for the menu bar; elsewhere it is drawn as-is, and on the
/// dark panels of GNOME, most KDE themes and Windows 11 a black glyph is next
/// to invisible, so it is drawn white there.
fn tray_icon() -> tauri::Result<Image<'static>> {
    let icon = Image::from_bytes(include_bytes!("../icons/tray@2x.png"))?;
    if cfg!(target_os = "macos") {
        return Ok(icon.to_owned());
    }
    let mut rgba = icon.rgba().to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[..3].fill(0xff);
    }
    Ok(Image::new_owned(rgba, icon.width(), icon.height()))
}

/// A desktop notification, best effort (no notification is not an error).
fn notify(message: &str) {
    if cfg!(target_os = "macos") {
        let text = message.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("display notification \"{text}\" with title \"Plugpanel\"");
        let _ = Command::new("osascript").args(["-e", &script]).spawn();
    } else if which_any("notify-send").is_some() {
        let _ = Command::new("notify-send").args(["Plugpanel", message]).spawn();
    }
}

fn switch(app: &AppHandle, last: Arc<Mutex<Option<Snapshot>>>, tool: String, provider: String) {
    let app = app.clone();
    thread::spawn(move || {
        let result = Catalog::load(None).and_then(|catalog| {
            let tool = tools::get(&catalog, &tool)?;
            if which_harness(&tool).is_none() {
                return Err(plugpanel::Error(format!("{} is not installed", tool.label())));
            }
            tool.set(&provider)
        });
        match result {
            Ok(message) => notify(&message),
            Err(error) => notify(&format!("Switch failed: {error}")),
        }
        *last.lock().unwrap() = None; // force a rebuild: the tick may be stale
        refresh(&app, last);
    });
}

fn set_model(
    app: &AppHandle,
    last: Arc<Mutex<Option<Snapshot>>>,
    tool: String,
    provider: String,
    model: Option<String>,
) {
    let app = app.clone();
    thread::spawn(move || {
        let result = catalog::set_model_override(&tool, &provider, model.as_deref()).and_then(|_| {
            let catalog = Catalog::load(None)?;
            let t = tools::get(&catalog, &tool)?;
            t.set(&provider)
        });
        match result {
            Ok(message) => notify(&message),
            Err(error) => notify(&format!("Model change failed: {error}")),
        }
        *last.lock().unwrap() = None;
        refresh(&app, last);
    });
}

fn set_effort(
    app: &AppHandle,
    last: Arc<Mutex<Option<Snapshot>>>,
    tool: String,
    provider: String,
    effort: Option<String>,
) {
    let app = app.clone();
    thread::spawn(move || {
        let result = catalog::set_effort_override(&tool, &provider, effort.as_deref()).and_then(|_| {
            let catalog = Catalog::load(None)?;
            let t = tools::get(&catalog, &tool)?;
            if effort.is_none() {
                t.clear_effort()?;
            }
            t.set(&provider)
        });
        match result {
            Ok(message) => notify(&message),
            Err(error) => notify(&format!("Effort change failed: {error}")),
        }
        *last.lock().unwrap() = None;
        refresh(&app, last);
    });
}

fn copy_text(text: &str) {
    let cmd = if cfg!(target_os = "macos") {
        Some(("pbcopy", &[][..]))
    } else if which_any("wl-copy").is_some() {
        Some(("wl-copy", &[][..]))
    } else if which_any("xclip").is_some() {
        Some(("xclip", &["-selection", "clipboard"][..]))
    } else {
        None
    };
    if let Some((bin, args)) = cmd {
        if let Ok(mut child) = Command::new(bin).args(args).stdin(std::process::Stdio::piped()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                use std::io::Write;
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            notify(&format!("Copied: {text}"));
        }
    }
}

fn open_window(app: &AppHandle, url: &str) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    let Ok(url) = Url::parse(url) else { return };
    let built = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(url))
        .title("Plugpanel")
        .inner_size(1120.0, 820.0)
        .min_inner_size(720.0, 520.0)
        .build();
    if let Ok(window) = built {
        let _ = window.set_focus();
    }
}

/// The /nix/store/<hash>-<name> directory a path lives in, if any.
fn store_package(path: &Path) -> Option<PathBuf> {
    let resolved = realpath(path);
    let parts: Vec<_> = resolved.components().collect();
    let is_store = parts.len() > 3 && parts[1].as_os_str() == "nix" && parts[2].as_os_str() == "store";
    is_store.then(|| parts[..4].iter().collect())
}

/// The newer installed build of this app, when Nix has installed one since
/// it started (the running copy keeps the old code until restarted).
fn newer_build() -> Option<PathBuf> {
    let running = store_package(&std::env::current_exe().ok()?)?;
    let installed = store_package(Path::new(&which_any("plugpanel-desktop")?))?;
    (installed != running).then_some(installed)
}

fn restart_into(package: &Path) {
    let app_bundle = std::fs::read_dir(package.join("Applications")).ok().and_then(|mut entries| {
        entries.find_map(|e| e.ok().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "app")))
    });
    match app_bundle {
        Some(bundle) if cfg!(target_os = "macos") => {
            let _ = Command::new("open").arg("-n").arg(bundle).spawn();
        }
        _ => {
            let _ = Command::new(package.join("bin").join("plugpanel-desktop")).spawn();
        }
    }
}

/// `--print-menu`: print what the menu would show, without a GUI (a check
/// that reads the real catalog and harness configs).
fn print_menu() {
    let snap = snapshot();
    if let Some(error) = &snap.error {
        println!("catalog error: {error}");
    }
    for entry in &snap.entries {
        let current = entry.current.as_deref().unwrap_or("-");
        println!(
            "{} [{}] {}",
            entry.label,
            if entry.installed { current } else { "not installed" },
            entry.detail
        );
        for (provider, label) in &entry.providers {
            let mark = if entry.current.as_deref() == Some(provider.as_str()) { "x" } else { " " };
            println!("  [{mark}] {label} ({provider})");
        }
        if let Some(model) = &entry.current_model {
            println!("  model: {model}");
        }
        if let Some(effort) = &entry.current_effort {
            println!("  effort: {effort}");
        }
    }
    if let Some(update) = &snap.update {
        println!("update available: {}", update.display());
    }
}

fn main() {
    if std::env::args().any(|a| a == "--print-menu") {
        // Exit quietly when piped into `head`, instead of panicking.
        plugpanel::sys::default_sigpipe();
        print_menu();
        return;
    }
    // The routing page's server, inside this process.
    let (server, listener) = match plugpanel::ui::bind(0, None) {
        Ok(bound) => bound,
        Err(error) => {
            eprintln!("plugpanel-desktop: {error}");
            std::process::exit(1);
        }
    };
    let url = server.url();
    thread::spawn(move || plugpanel::ui::run_server(server, listener));

    let last: Arc<Mutex<Option<Snapshot>>> = Arc::new(Mutex::new(None));
    let open_url = url.clone();
    let reopen_url = url.clone();
    let app = tauri::Builder::default()
        .setup({
            let last = Arc::clone(&last);
            move |app| {
                // A menu bar app, never in the Dock (Info.plist also sets
                // LSUIElement, so it does not flash there at launch).
                #[cfg(target_os = "macos")]
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);

                let handle = app.handle().clone();
                let menu = build_menu(&handle, &Snapshot { entries: Vec::new(), error: None, update: None })?;
                let icon = tray_icon()?;
                let menu_last = Arc::clone(&last);
                TrayIconBuilder::with_id(TRAY_ID)
                    .icon_templated(icon)
                    .tooltip("Plugpanel")
                    .menu(&menu)
                    .show_menu_on_left_click(true)
                    .on_menu_event(move |app, event| {
                        let id = event.id().as_ref().to_string();
                        if let Some(rest) = id.strip_prefix("use:") {
                            if let Some((tool, provider)) = rest.split_once(':') {
                                switch(app, Arc::clone(&menu_last), tool.into(), provider.into());
                            }
                        } else if let Some(rest) = id.strip_prefix("model:") {
                            let mut parts = rest.splitn(3, ':');
                            if let (Some(tool), Some(provider), Some(model)) =
                                (parts.next(), parts.next(), parts.next())
                            {
                                let model = (model != "__reset").then(|| model.to_string());
                                set_model(app, Arc::clone(&menu_last), tool.into(), provider.into(), model);
                            }
                        } else if let Some(rest) = id.strip_prefix("effort:") {
                            let mut parts = rest.splitn(3, ':');
                            if let (Some(tool), Some(provider), Some(effort)) =
                                (parts.next(), parts.next(), parts.next())
                            {
                                let effort = (effort != "__reset").then(|| effort.to_string());
                                set_effort(app, Arc::clone(&menu_last), tool.into(), provider.into(), effort);
                            }
                        } else if let Some(rest) = id.strip_prefix("copy:") {
                            if let Some((tool, provider)) = rest.split_once(':') {
                                copy_text(&format!("plugpanel run {tool} {provider}"));
                            }
                        } else if id == "refresh" {
                            *menu_last.lock().unwrap() = None;
                            refresh(app, Arc::clone(&menu_last));
                        } else if id == "open" {
                            open_window(app, &open_url);
                        } else if id == "update" {
                            if let Some(package) = newer_build() {
                                restart_into(&package);
                                app.exit(0);
                            }
                        } else if id == "quit" {
                            app.exit(0);
                        }
                    })
                    .build(app)?;

                // First read now, then every REFRESH.
                refresh(&handle, Arc::clone(&last));
                let tick_last = Arc::clone(&last);
                let tick_handle = handle.clone();
                thread::spawn(move || loop {
                    thread::sleep(REFRESH);
                    refresh(&tick_handle, Arc::clone(&tick_last));
                });
                Ok(())
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to start Plugpanel");

    app.run(move |app, event| match event {
        // Closing the routing window keeps the menu bar app running.
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        // Opening the app again while it runs (Finder, `open`) shows the
        // routing page: a way in when the menu bar has no room for the icon.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => open_window(app, &reopen_url),
        _ => {
            let _ = (app, &reopen_url);
        }
    });
}
