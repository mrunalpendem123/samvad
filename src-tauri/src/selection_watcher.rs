use crate::input::{self, EnigoState};
use crate::settings;
use crate::utils::show_enhance_overlay;
use log::{debug, error};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Default)]
struct SelectionState {
    mouse_down_pos: Option<(f64, f64)>,
    last_mouse_pos: Option<(f64, f64)>,
    last_trigger: Option<Instant>,
}

#[cfg(target_os = "macos")]
pub fn start_selection_watcher(app_handle: AppHandle) {
    std::thread::spawn(move || {
        let state = Arc::new(Mutex::new(SelectionState::default()));
        let app_handle = app_handle.clone();

        let callback = move |event: rdev::Event| {
            let mut state_lock = match state.lock() {
                Ok(lock) => lock,
                Err(_) => return,
            };

            match event.event_type {
                rdev::EventType::MouseMove { x, y } => {
                    state_lock.last_mouse_pos = Some((x, y));
                }
                rdev::EventType::ButtonPress(rdev::Button::Left) => {
                    if let Some(pos) = state_lock.last_mouse_pos {
                        state_lock.mouse_down_pos = Some(pos);
                    }
                }
                rdev::EventType::ButtonRelease(rdev::Button::Left) => {
                    let mouse_down_pos = state_lock.mouse_down_pos.take();
                    let now = Instant::now();
                    if let Some(last) = state_lock.last_trigger {
                        if now.duration_since(last) < Duration::from_millis(300) {
                            return;
                        }
                    }

                    if let Some((start_x, start_y)) = mouse_down_pos {
                        let (end_x, end_y) = match state_lock.last_mouse_pos {
                            Some(pos) => pos,
                            None => return,
                        };
                        let dx = (end_x - start_x).abs();
                        let dy = (end_y - start_y).abs();
                        if dx < 3.0 && dy < 3.0 {
                            return;
                        }
                    } else {
                        return;
                    }

                    if let Some(selected_text) = capture_selected_text(&app_handle) {
                        state_lock.last_trigger = Some(now);
                        show_enhance_overlay(&app_handle, selected_text, "selection", None);
                    }
                }
                _ => {}
            }
        };

        if let Err(err) = rdev::listen(callback) {
            error!("Selection watcher failed: {:?}", err);
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn start_selection_watcher(_app_handle: AppHandle) {}

fn capture_selected_text(app_handle: &AppHandle) -> Option<String> {
    let settings = settings::get_settings(app_handle);
    if !settings.post_process_enabled {
        return None;
    }

    let enigo_state = app_handle.try_state::<EnigoState>()?;
    let mut enigo = enigo_state.0.lock().ok()?;

    let clipboard = app_handle.clipboard();
    let original = clipboard.read_text().unwrap_or_default();

    if input::send_copy_cmd_c(&mut enigo).is_err() {
        return None;
    }

    std::thread::sleep(Duration::from_millis(80));

    let selected = clipboard.read_text().unwrap_or_default();
    if let Err(err) = clipboard.write_text(&original) {
        debug!("Failed to restore clipboard after selection: {}", err);
    }

    let selected = selected.trim();
    if selected.is_empty() {
        return None;
    }

    Some(selected.to_string())
}
