//! Android JNI bridge (`es.nico.degenview.DegenViewBridge`): connects DegenView's portable
//! services (secure storage, notifications, background alert agent, file picker/exporter,
//! system clipboard, soft keyboard, window insets and browser links) to the Kotlin host.

#![cfg(target_os = "android")]

use crate::model::alert::AlertNotificationPermission;
use eframe::egui;
use jni::objects::{Global, JByteArray, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::{Env, EnvUnowned, JavaVM, jni_sig, jni_str};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

struct BridgeVm {
    vm: JavaVM,
    bridge_class: Global<JClass<'static>>,
}

static BRIDGE: OnceLock<BridgeVm> = OnceLock::new();
static DOWNLOADS_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Safe-area + IME insets in physical pixels `[left, top, right, bottom]`, stored as IEEE-754 bits.
static INSET_LEFT_PX: AtomicU32 = AtomicU32::new(0);
static INSET_TOP_PX: AtomicU32 = AtomicU32::new(0);
static INSET_RIGHT_PX: AtomicU32 = AtomicU32::new(0);
static INSET_BOTTOM_PX: AtomicU32 = AtomicU32::new(0);

static SOFT_INPUT_SHOWN: AtomicBool = AtomicBool::new(false);
static NEXT_PICK_ID: AtomicU64 = AtomicU64::new(1);

struct PendingPick {
    outcomes: Mutex<HashMap<u64, Option<PathBuf>>>,
    ready: Condvar,
}

static FILE_PICKS: OnceLock<PendingPick> = OnceLock::new();

/// The system back button: the press is remembered for the next frame, which closes what is
/// open or lets the key through to the charts.
#[unsafe(no_mangle)]
pub extern "system" fn Java_es_nico_degenview_DegenViewBridge_nativeBackPressed<'caller>(
    _unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jboolean {
    BACK_PRESSED.store(true, Ordering::Relaxed);
    if BACK_AVAILABLE.load(Ordering::Relaxed) {
        jni::sys::JNI_TRUE
    } else {
        jni::sys::JNI_FALSE
    }
}

/// The activity's input handle: the soft keyboard's state is read from it once per frame.
static ANDROID_APP: OnceLock<android_activity::AndroidApp> = OnceLock::new();

/// The keyboard text the frames have already been given; only the difference is ever new.
static IME_LAST: Mutex<String> = Mutex::new(String::new());

/// Whether egui is holding a preedit from the keyboard's composition.
static IME_COMPOSING: AtomicBool = AtomicBool::new(false);

/// The system back button, pressed since the last frame that looked at it.
static BACK_PRESSED: AtomicBool = AtomicBool::new(false);

/// The keyboard's selection-menu action since the last frame: [`MENU_CUT`]…[`MENU_SELECT_ALL`],
/// or zero for none. Written from the IME's thread by the wrapped input connection.
static MENU_ACTION: AtomicI32 = AtomicI32::new(0);

/// Gboard's Cut in its selection menu.
pub const MENU_CUT: i32 = 1;
/// Gboard's Copy.
pub const MENU_COPY: i32 = 2;
/// Gboard's Paste.
pub const MENU_PASTE: i32 = 3;
/// Gboard's Select all.
pub const MENU_SELECT_ALL: i32 = 4;

/// Whether the frame before had something back could close; the JNI answer while the
/// UI thread decides what to do with the press.
static BACK_AVAILABLE: AtomicBool = AtomicBool::new(false);

fn file_picks() -> &'static PendingPick {
    FILE_PICKS.get_or_init(|| PendingPick {
        outcomes: Mutex::new(HashMap::new()),
        ready: Condvar::new(),
    })
}

/// Initializes environment directories from `AndroidApp` if `nativeInit` has not already set them.
pub fn init_from_android_app(app: &android_activity::AndroidApp) {
    let _ = ANDROID_APP.set(app.clone());
    if let Some(internal) = app.internal_data_path() {
        let data = internal.join("data");
        let cache = internal
            .parent()
            .map(|parent| parent.join("cache"))
            .unwrap_or_else(|| internal.join("cache"));
        let downloads = app
            .external_data_path()
            .unwrap_or_else(|| internal.clone())
            .join("Downloads");
        apply_paths(&internal, &data, &cache, &downloads);
    }
    // The keys of this build go into the app's own `api` file before anything reads it.
    crate::service::offline::seed_api_file();
}

/// What the soft keyboard typed, as the frame about to run should see it.
///
/// The keyboard talks to `GameActivity`'s input connection, whose state `android-activity`
/// keeps on the [`android_activity::AndroidApp`]. winit's Android backend never forwards that
/// state — it maps only keys and motion — so without this egui's text fields would see no
/// typing at all. Each frame reads the state once and turns the difference since the last
/// frame into the IME events egui understands: committed text as it arrives, a composition as
/// a preedit, and the keyboard's own backspaces as deletions around the cursor.
pub fn poll_text_input(raw_input: &mut egui::RawInput) {
    let Some(app) = ANDROID_APP.get() else {
        return;
    };
    let state = app.text_input_state();
    let text = state.text;
    let mut last = IME_LAST.lock().unwrap_or_else(|error| error.into_inner());
    let composed = state
        .compose_region
        .filter(|span| span.start < span.end)
        .and_then(|span| text.get(span.start..span.end).map(|part| (span, part)));
    match composed {
        // A composition in progress: whatever sits before it is already committed, and the
        // composed part itself stays a preedit until the keyboard finishes it.
        Some((span, part)) => {
            let committed = text.get(..span.start).unwrap_or("");
            ime_difference(raw_input, &mut last, committed);
            IME_COMPOSING.store(true, Ordering::Relaxed);
            raw_input
                .events
                .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: part.to_owned(),
                    active_range_chars: None,
                }));
        }
        None => {
            // Whether the composition ended in a commit (the difference below carries it) or
            // was cancelled, egui's preedit must go.
            if IME_COMPOSING.swap(false, Ordering::Relaxed) {
                raw_input
                    .events
                    .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                        text: String::new(),
                        active_range_chars: None,
                    }));
            }
            ime_difference(raw_input, &mut last, &text);
        }
    }
}

/// Takes the back button press for this frame, if one arrived.
pub fn take_back_press() -> bool {
    BACK_PRESSED.swap(false, Ordering::Relaxed)
}

/// What the last frame could go back to, read by the JNI thread when the button is pressed.
pub fn note_back_available(available: bool) {
    BACK_AVAILABLE.store(available, Ordering::Relaxed);
}

/// The keyboard's selection menu (Cut, Copy, Paste, Select all): GameTextInput's own
/// connection inherits a `performContextMenuAction` that does nothing, so the wrapper on
/// the surface view hands the action here instead, and the frame turns it into the event
/// the focused field already understands.
#[unsafe(no_mangle)]
pub extern "system" fn Java_es_nico_degenview_DegenViewBridge_nativeContextMenuAction<'caller>(
    _unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    action: jint,
) {
    MENU_ACTION.store(action, Ordering::Relaxed);
}

/// The menu action the keyboard asked for since the last frame; zero when there was none.
pub fn take_menu_action() -> i32 {
    MENU_ACTION.swap(0, Ordering::Relaxed)
}

/// Whether the connection data would go out on right now is WiFi. The phone answers from its
/// active network; anything it cannot say reads as "not WiFi", which keeps a metered download
/// from starting by mistake.
pub fn wifi_connected() -> bool {
    with_bridge(|env, class| {
        let val =
            env.call_static_method(class, jni_str!("isWifiConnected"), jni_sig!("()Z"), &[])?;
        Ok(val.z().unwrap_or(false))
    })
    .unwrap_or(false)
}

/// Hands the keyboard's buffer over to the field that just took the focus. The keyboard
/// keeps one buffer for the whole app, so without this the old field's text — and a
/// half-typed composition riding in it — would reach the new field as a commit (the
/// "auto paste" that filled every search with the last symbol typed) or linger there as a
/// preedit that never went away.
pub fn resync_text_input(raw_input: &mut egui::RawInput) {
    let Some(app) = ANDROID_APP.get() else {
        return;
    };
    // The new field's text lives in egui; as far as the keyboard is concerned it starts
    // empty, and what the user types next arrives as fresh input against this state.
    app.set_text_input_state(android_activity::input::TextInputState::default());
    let mut last = IME_LAST.lock().unwrap_or_else(|error| error.into_inner());
    last.clear();
    if IME_COMPOSING.swap(false, Ordering::Relaxed) {
        raw_input
            .events
            .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            }));
    }
}

/// Turns what changed since `last` into the events one text field expects: new text as a
/// commit, a shorter tail as deletions around the cursor, and anything else as a resync —
/// the field and the keyboard disagree (a reset, an edit made without the keyboard), so the
/// keyboard's state wins and the frame hears nothing.
fn ime_difference(raw_input: &mut egui::RawInput, last: &mut String, text: &str) {
    if text == last.as_str() {
        return;
    }
    if text.starts_with(last.as_str()) {
        let inserted = &text[last.len()..];
        if !inserted.is_empty() {
            raw_input
                .events
                .push(egui::Event::Ime(egui::ImeEvent::Commit(
                    inserted.to_owned(),
                )));
        }
    } else if last.starts_with(text) {
        let removed = last[text.len()..].chars().count();
        if text.is_empty() {
            // The keyboard cleared its whole buffer — the clear button after Select All. A
            // Backspace takes the field's selection with it, whole; DeleteSurrounding would run
            // from the caret Select All pins to the far edge, where nothing sits before it.
            for pressed in [true, false] {
                raw_input.events.push(egui::Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: Some(egui::Key::Backspace),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        } else if removed > 0 && removed <= 64 {
            raw_input
                .events
                .push(egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
                    before_chars: removed,
                    after_chars: 0,
                }));
        }
    }
    last.clear();
    last.push_str(text);
}

fn apply_paths(home: &Path, data: &Path, cache: &Path, downloads: &Path) {
    let _ = std::fs::create_dir_all(home);
    let _ = std::fs::create_dir_all(data);
    let _ = std::fs::create_dir_all(cache);
    let _ = std::fs::create_dir_all(downloads);
    let _ = DOWNLOADS_DIR.set(downloads.to_path_buf());
    // SAFETY: called once during Android process initialization before worker threads read env vars.
    unsafe {
        if std::env::var_os("HOME").is_none_or(|v| v.is_empty()) {
            std::env::set_var("HOME", home);
        }
        if std::env::var_os("XDG_DATA_HOME").is_none_or(|v| v.is_empty()) {
            std::env::set_var("XDG_DATA_HOME", data);
        }
        if std::env::var_os("XDG_CACHE_HOME").is_none_or(|v| v.is_empty()) {
            std::env::set_var("XDG_CACHE_HOME", cache);
        }
        if std::env::var_os(crate::paths::CACHE_DIR_ENV).is_none_or(|v| v.is_empty()) {
            std::env::set_var(crate::paths::CACHE_DIR_ENV, cache.join("es.nico.degenview"));
        }
    }
}

pub fn downloads_dir() -> Option<PathBuf> {
    DOWNLOADS_DIR
        .get()
        .cloned()
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Downloads")))
}

/// Physical pixel insets `[left, top, right, bottom]` reported by Android `WindowInsetsCompat`
/// (status bar, display cutout, navigation bar and IME soft keyboard).
pub fn safe_insets_px() -> [f32; 4] {
    [
        f32::from_bits(INSET_LEFT_PX.load(Ordering::Relaxed)),
        f32::from_bits(INSET_TOP_PX.load(Ordering::Relaxed)),
        f32::from_bits(INSET_RIGHT_PX.load(Ordering::Relaxed)),
        f32::from_bits(INSET_BOTTOM_PX.load(Ordering::Relaxed)),
    ]
}

fn with_bridge<T>(
    call: impl FnOnce(&mut Env<'_>, &JClass<'_>) -> Result<T, jni::errors::Error>,
) -> Option<T> {
    let bridge = BRIDGE.get()?;
    bridge
        .vm
        .attach_current_thread(|env| call(env, bridge.bridge_class.as_ref()))
        .ok()
}

fn jstring_to_rust(env: &mut Env<'_>, object: JObject<'_>) -> Option<String> {
    if object.is_null() {
        return None;
    }
    let jstr = unsafe { JString::from_raw(env, object.into_raw()) };
    jstr.mutf8_chars(env)
        .ok()
        .map(|chars| chars.to_str().into_owned())
}

// MARK: JNI exports called from Kotlin (`es.nico.degenview.DegenViewBridge`)

#[unsafe(no_mangle)]
pub extern "system" fn Java_es_nico_degenview_DegenViewBridge_nativeInit<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    class: JClass<'caller>,
    data_dir: JString<'caller>,
    cache_dir: JString<'caller>,
    downloads_dir: JString<'caller>,
) {
    let outcome = unowned_env.with_env(|env| -> Result<(), jni::errors::Error> {
        let vm = env.get_java_vm()?;
        let global_class = env.new_global_ref(class)?;
        let _ = BRIDGE.set(BridgeVm {
            vm,
            bridge_class: global_class,
        });
        let data = PathBuf::from(data_dir.mutf8_chars(env)?.to_str().as_ref());
        let cache = PathBuf::from(cache_dir.mutf8_chars(env)?.to_str().as_ref());
        let downloads = PathBuf::from(downloads_dir.mutf8_chars(env)?.to_str().as_ref());
        let home = data.parent().unwrap_or(&data).to_path_buf();
        apply_paths(&home, &data, &cache, &downloads);
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_es_nico_degenview_DegenViewBridge_nativeUpdateInsets<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    left_px: jfloat,
    top_px: jfloat,
    right_px: jfloat,
    bottom_px: jfloat,
) {
    INSET_LEFT_PX.store(left_px.max(0.0).to_bits(), Ordering::Relaxed);
    INSET_TOP_PX.store(top_px.max(0.0).to_bits(), Ordering::Relaxed);
    INSET_RIGHT_PX.store(right_px.max(0.0).to_bits(), Ordering::Relaxed);
    INSET_BOTTOM_PX.store(bottom_px.max(0.0).to_bits(), Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_es_nico_degenview_DegenViewBridge_nativeDeliverPickedFile<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    request_id: jlong,
    local_path: JString<'caller>,
) {
    let outcome = unowned_env.with_env(|env| -> Result<(), jni::errors::Error> {
        let path = if local_path.is_null() {
            None
        } else {
            let text = local_path.mutf8_chars(env)?.to_str().into_owned();
            (!text.is_empty()).then(|| PathBuf::from(text))
        };
        let picks = file_picks();
        if let Ok(mut map) = picks.outcomes.lock() {
            map.insert(request_id as u64, path);
            picks.ready.notify_all();
        }
        Ok(())
    });
    outcome.resolve::<jni::errors::LogErrorAndDefault>();
}

// MARK: Secure storage (Android Keystore AES-256-GCM)

pub fn secret_read(service: &str, account: &str) -> Option<String> {
    with_bridge(|env, class| {
        let svc = JString::from_str(env, service)?;
        let acc = JString::from_str(env, account)?;
        let val = env.call_static_method(
            class,
            jni_str!("secretRead"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
            &[JValue::Object(&svc), JValue::Object(&acc)],
        )?;
        Ok(val.l().ok().and_then(|obj| jstring_to_rust(env, obj)))
    })
    .flatten()
}

pub fn secret_exists(service: &str, account: &str) -> bool {
    with_bridge(|env, class| {
        let svc = JString::from_str(env, service)?;
        let acc = JString::from_str(env, account)?;
        let val = env.call_static_method(
            class,
            jni_str!("secretExists"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Z"),
            &[JValue::Object(&svc), JValue::Object(&acc)],
        )?;
        val.z()
    })
    .unwrap_or(false)
}

pub fn secret_write(service: &str, account: &str, secret: &str) -> Result<(), String> {
    let ok = with_bridge(|env, class| {
        let svc = JString::from_str(env, service)?;
        let acc = JString::from_str(env, account)?;
        let sec = JString::from_str(env, secret)?;
        let val = env.call_static_method(
            class,
            jni_str!("secretWrite"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Z"),
            &[
                JValue::Object(&svc),
                JValue::Object(&acc),
                JValue::Object(&sec),
            ],
        )?;
        val.z()
    })
    .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err("Android Keystore write failed".to_owned())
    }
}

pub fn secret_delete(service: &str, account: &str) -> Result<(), String> {
    let ok = with_bridge(|env, class| {
        let svc = JString::from_str(env, service)?;
        let acc = JString::from_str(env, account)?;
        let val = env.call_static_method(
            class,
            jni_str!("secretDelete"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Z"),
            &[JValue::Object(&svc), JValue::Object(&acc)],
        )?;
        val.z()
    })
    .unwrap_or(true);
    if ok {
        Ok(())
    } else {
        Err("Android Keystore delete failed".to_owned())
    }
}

// MARK: Notifications, sound & Foreground Background Service

fn map_permission_code(code: i32) -> AlertNotificationPermission {
    match code {
        1 => AlertNotificationPermission::NotDetermined,
        2 => AlertNotificationPermission::Denied,
        3 => AlertNotificationPermission::Authorized,
        _ => AlertNotificationPermission::Unknown,
    }
}

pub fn post_notification(id: &str, title: &str, body: &str, sound: bool) -> Result<(), String> {
    let ok = with_bridge(|env, class| {
        let jid = JString::from_str(env, id)?;
        let jtitle = JString::from_str(env, title)?;
        let jbody = JString::from_str(env, body)?;
        let val = env.call_static_method(
            class,
            jni_str!("postNotification"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)Z"),
            &[
                JValue::Object(&jid),
                JValue::Object(&jtitle),
                JValue::Object(&jbody),
                JValue::Bool(jboolean::from(sound)),
            ],
        )?;
        val.z()
    })
    .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err("Notification permission denied or notification failed".to_owned())
    }
}

pub fn notification_permission() -> AlertNotificationPermission {
    with_bridge(|env, class| {
        let val = env.call_static_method(
            class,
            jni_str!("notificationPermission"),
            jni_sig!("()I"),
            &[],
        )?;
        val.i()
    })
    .map(map_permission_code)
    .unwrap_or(AlertNotificationPermission::Unknown)
}

pub fn request_notification_permission() -> Result<AlertNotificationPermission, String> {
    with_bridge(|env, class| {
        let val = env.call_static_method(
            class,
            jni_str!("requestNotificationPermission"),
            jni_sig!("()I"),
            &[],
        )?;
        val.i()
    })
    .map(map_permission_code)
    .ok_or_else(|| "Android notification bridge unavailable".to_owned())
}

pub fn background_service_enabled() -> bool {
    with_bridge(|env, class| {
        let val = env.call_static_method(
            class,
            jni_str!("isBackgroundServiceEnabled"),
            jni_sig!("()Z"),
            &[],
        )?;
        val.z()
    })
    .unwrap_or(false)
}

pub fn set_background_service_enabled(enabled: bool) -> bool {
    with_bridge(|env, class| {
        let val = env.call_static_method(
            class,
            jni_str!("setBackgroundServiceEnabled"),
            jni_sig!("(Z)Z"),
            &[JValue::Bool(jboolean::from(enabled))],
        )?;
        val.z()
    })
    .unwrap_or(false)
}

pub fn open_notification_settings() {
    let _ = with_bridge(|env, class| {
        env.call_static_method(
            class,
            jni_str!("openSystemNotificationSettings"),
            jni_sig!("()V"),
            &[],
        )?;
        Ok(())
    });
}

pub fn play_alert_sound() {
    let _ = with_bridge(|env, class| {
        env.call_static_method(class, jni_str!("playAlertSound"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

// MARK: File picker & MediaStore / Share Sheet export

pub fn pick_open_file(title: &str, mime_types: &[&str]) -> Option<PathBuf> {
    let request_id = NEXT_PICK_ID.fetch_add(1, Ordering::Relaxed);
    let mimes = mime_types.join(",");
    let started = with_bridge(|env, class| {
        let jtitle = JString::from_str(env, title)?;
        let jmimes = JString::from_str(env, &mimes)?;
        let val = env.call_static_method(
            class,
            jni_str!("requestOpenFile"),
            jni_sig!("(JLjava/lang/String;Ljava/lang/String;)Z"),
            &[
                JValue::Long(request_id as jlong),
                JValue::Object(&jtitle),
                JValue::Object(&jmimes),
            ],
        )?;
        val.z()
    })
    .unwrap_or(false);
    if !started {
        return None;
    }
    let picks = file_picks();
    let mut guard = picks.outcomes.lock().ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    loop {
        if let Some(result) = guard.remove(&request_id) {
            return result;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let (next, _) = picks
            .ready
            .wait_timeout(guard, deadline.saturating_duration_since(now))
            .ok()?;
        guard = next;
    }
}

pub fn export_file(path: &Path, mime_type: &str, share: bool) -> bool {
    let Some(path_str) = path.to_str() else {
        return false;
    };
    let display_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("degenview-export");
    with_bridge(|env, class| {
        let jpath = JString::from_str(env, path_str)?;
        let jname = JString::from_str(env, display_name)?;
        let jmime = JString::from_str(env, mime_type)?;
        let val = env.call_static_method(
            class,
            jni_str!("exportFile"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)Z"),
            &[
                JValue::Object(&jpath),
                JValue::Object(&jname),
                JValue::Object(&jmime),
                JValue::Bool(jboolean::from(share)),
            ],
        )?;
        val.z()
    })
    .unwrap_or(false)
}

pub fn share_or_reveal_file(path: &Path) {
    let mime = match path.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    let _ = export_file(path, mime, true);
}

// MARK: Clipboard, soft keyboard, browser & diagnostics

pub fn clipboard_get_text() -> Option<String> {
    with_bridge(|env, class| {
        let val = env.call_static_method(
            class,
            jni_str!("clipboardGetText"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?;
        Ok(val.l().ok().and_then(|obj| jstring_to_rust(env, obj)))
    })
    .flatten()
}

pub fn clipboard_set_text(text: &str) {
    let _ = with_bridge(|env, class| {
        let jtext = JString::from_str(env, text)?;
        env.call_static_method(
            class,
            jni_str!("clipboardSetText"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&jtext)],
        )?;
        Ok(())
    });
}

pub fn clipboard_get_image_bytes() -> Option<Vec<u8>> {
    with_bridge(|env, class| {
        let val = env.call_static_method(
            class,
            jni_str!("clipboardGetImageBytes"),
            jni_sig!("()[B"),
            &[],
        )?;
        let Ok(obj) = val.l() else {
            return Ok(None);
        };
        if obj.is_null() {
            return Ok(None);
        }
        let array = unsafe { JByteArray::from_raw(env, obj.into_raw()) };
        Ok(env.convert_byte_array(&array).ok())
    })
    .flatten()
}

pub fn clipboard_set_image_png(png_bytes: &[u8]) {
    let _ = with_bridge(|env, class| {
        let array = env.byte_array_from_slice(png_bytes)?;
        env.call_static_method(
            class,
            jni_str!("clipboardSetImagePng"),
            jni_sig!("([B)V"),
            &[JValue::Object(&array)],
        )?;
        Ok(())
    });
}

pub fn set_soft_keyboard_visible(visible: bool) {
    let prev = SOFT_INPUT_SHOWN.swap(visible, Ordering::Relaxed);
    if prev == visible {
        return;
    }
    let _ = with_bridge(|env, class| {
        env.call_static_method(
            class,
            jni_str!("setSoftKeyboardVisible"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(jboolean::from(visible))],
        )?;
        Ok(())
    });
}

pub fn open_url(url: &str) {
    let _ = with_bridge(|env, class| {
        let jurl = JString::from_str(env, url)?;
        env.call_static_method(
            class,
            jni_str!("openUrl"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&jurl)],
        )?;
        Ok(())
    });
}

pub fn log_error(message: &str) {
    let _ = with_bridge(|env, class| {
        let jmsg = JString::from_str(env, message)?;
        env.call_static_method(
            class,
            jni_str!("logError"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&jmsg)],
        )?;
        Ok(())
    });
}
