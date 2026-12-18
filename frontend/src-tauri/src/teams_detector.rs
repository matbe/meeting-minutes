use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::RwLock;

// ---------------------------------------------------------------------------
// Background task (copied from audio/system_detector.rs)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BackgroundTask {
    handle: Option<tokio::task::JoinHandle<()>>,
    stop_sender: Option<tokio::sync::oneshot::Sender<()>>,
}

impl BackgroundTask {
    fn start<F>(&mut self, task: F)
    where
        F: FnOnce(
                Arc<std::sync::atomic::AtomicBool>,
                tokio::sync::oneshot::Receiver<()>,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
            + Send
            + 'static,
    {
        if self.handle.is_some() {
            return;
        }

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let running = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let running_clone = running.clone();

        let handle = tokio::spawn(async move {
            task(running_clone, stop_rx).await;
        });

        self.handle = Some(handle);
        self.stop_sender = Some(stop_tx);
    }

    fn stop(&mut self) {
        if let Some(sender) = self.stop_sender.take() {
            let _ = sender.send(());
        }
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

impl Drop for BackgroundTask {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TeamsDetectionState {
    Idle,
    MeetingDetected,
    InMeeting,
    MeetingEnding,
}

impl Default for TeamsDetectionState {
    fn default() -> Self {
        Self::Idle
    }
}

/// Managed Tauri state
pub struct TeamsDetectorState {
    inner: Arc<RwLock<DetectorInner>>,
}

impl Default for TeamsDetectorState {
    fn default() -> Self {
        Self {
            inner: Arc::new(RwLock::new(DetectorInner::default())),
        }
    }
}

impl TeamsDetectorState {
    /// Expose inner lock for tray menu (non-async, try_read).
    pub fn get_lock(&self) -> &RwLock<DetectorInner> {
        &self.inner
    }
}

/// Screen rectangle of a Teams window, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// Result of one detection poll while Teams is in a call.
#[derive(Debug, Clone)]
struct Detection {
    /// Meeting subjects in the titles of all Teams meeting windows, topmost first.
    titles: Vec<String>,
    rect: Option<WindowRect>,
    /// True when the call was confirmed by Teams capturing audio,
    /// false when it was inferred from window titles only.
    from_audio: bool,
    /// Microphone and speaker Teams is using, when known.
    mic_device: Option<String>,
    speaker_device: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum OverlayMode {
    MeetingDetected,
    MeetingEnded,
    MeetingChanged,
}

pub struct DetectorInner {
    pub state: TeamsDetectionState,
    pub meeting_title: Option<String>,
    meeting_started_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Timestamp when the last meeting ended. Used to enforce a cooldown
    /// period so post-meeting Teams screens don't trigger an immediate
    /// re-detection (window-title fallback only).
    last_ended_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Where the meeting window is, so the overlay opens on the same monitor.
    meeting_rect: Option<WindowRect>,
    /// Microphone and speaker Teams is using for the current call.
    pub mic_device: Option<String>,
    pub speaker_device: Option<String>,
    /// Consecutive polls the devices above have stayed the same.
    devices_stable_polls: u32,
    /// Devices last handed to the recording to follow.
    followed_devices: Option<(Option<String>, Option<String>)>,
    consecutive_detected: u32,
    consecutive_absent: u32,
    overlay: Option<OverlayMode>,
    /// Another subject than `meeting_title`, and the polls it has been there.
    new_title: Option<(String, u32)>,
    /// Subject of the ended meeting the current recording still holds.
    recorded_title: Option<String>,
    /// Offer to record the current meeting once the previous recording stopped.
    prompt_after_stop: bool,
    /// Countdown that stops the recording after a meeting ends.
    auto_stop: Option<tokio::task::JoinHandle<()>>,
    background: BackgroundTask,
}

impl Default for DetectorInner {
    fn default() -> Self {
        Self {
            state: TeamsDetectionState::Idle,
            meeting_title: None,
            meeting_started_at: None,
            last_ended_at: None,
            meeting_rect: None,
            mic_device: None,
            speaker_device: None,
            devices_stable_polls: 0,
            followed_devices: None,
            consecutive_detected: 0,
            consecutive_absent: 0,
            overlay: None,
            new_title: None,
            recorded_title: None,
            prompt_after_stop: false,
            auto_stop: None,
            background: BackgroundTask::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Platform-specific detection (Windows)
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod win {
    use super::WindowRect;
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{Interface, PCWSTR, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{BOOL, ERROR_SUCCESS, HWND, LPARAM, RECT, TRUE};
    use windows::Win32::Media::Audio::{
        eCapture, eRender, AudioSessionStateActive, EDataFlow, IAudioSessionControl2,
        IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, RRF_RT_REG_QWORD,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible,
    };

    /// Patterns that indicate a regular (non-meeting) Teams window.
    const NON_MEETING_PATTERNS: &[&str] = &[
        "Microsoft Teams",
        "Chat |",
        "Activity |",
        "Calendar |",
        "Teams |",
        "Files |",
        "Apps |",
        "Calls |",
        "Copilot |",
        "OneDrive |",
        "People |",
        "Search |",
        "Settings |",
        "Assignments |",
        "Planner |",
        "Approvals |",
        "Communities |",
        "Community |",
        "Shifts |",
        "Viva ",
    ];

    pub struct TeamsWindow {
        pub title: String,
        pub is_meeting: bool,
        pub rect: Option<WindowRect>,
    }

    /// All visible, titled windows belonging to the given set of PIDs.
    pub fn find_teams_windows(teams_pids: &HashSet<u32>) -> Vec<TeamsWindow> {
        struct CallbackData {
            pids: HashSet<u32>,
            results: Vec<TeamsWindow>,
        }

        let mut data = CallbackData {
            pids: teams_pids.clone(),
            results: Vec::new(),
        };

        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_callback),
                LPARAM(&mut data as *mut CallbackData as isize),
            );
        }

        return data.results;

        unsafe extern "system" fn enum_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let data = unsafe { &mut *(lparam.0 as *mut CallbackData) };

            if !IsWindowVisible(hwnd).as_bool() {
                return TRUE;
            }

            let mut pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if !data.pids.contains(&pid) {
                return TRUE;
            }

            let len = unsafe { GetWindowTextLengthW(hwnd) };
            if len == 0 {
                return TRUE;
            }

            let mut buf = vec![0u16; (len + 1) as usize];
            let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
            if copied == 0 {
                return TRUE;
            }
            buf.truncate(copied as usize);

            let title = OsString::from_wide(&buf).to_string_lossy().into_owned();
            if title.is_empty() {
                return TRUE;
            }

            let mut r = RECT::default();
            let rect = unsafe { GetWindowRect(hwnd, &mut r) }.ok().map(|_| WindowRect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            });

            let is_meeting = !NON_MEETING_PATTERNS
                .iter()
                .any(|p| title.starts_with(p) || title == *p);

            data.results.push(TeamsWindow { title, is_meeting, rect });
            TRUE
        }
    }

    /// Teams view labels that prefix the meeting subject in window titles.
    const VIEW_LABELS: &[&str] = &["Meeting join", "Meeting compact view"];

    /// Extract the meeting subject from a Teams window title such as
    /// "Meeting join | <subject> | <organization> | <account> | Microsoft Teams".
    pub fn extract_meeting_title(raw_title: &str) -> String {
        raw_title
            .split(" | ")
            .map(str::trim)
            .find(|part| {
                !part.is_empty()
                    && *part != "Microsoft Teams"
                    && !part.contains('@')
                    && !VIEW_LABELS.contains(part)
            })
            .unwrap_or(raw_title)
            .to_string()
    }

    #[cfg(test)]
    mod tests {
        use super::extract_meeting_title;

        #[test]
        fn extracts_subject_from_teams_titles() {
            for raw in [
                "Weekly Sync | Contoso | user@example.com | Microsoft Teams",
                "Meeting join | Weekly Sync | Contoso | user@example.com | Microsoft Teams",
                "Meeting compact view | Weekly Sync | Contoso | Microsoft Teams",
            ] {
                assert_eq!(extract_meeting_title(raw), "Weekly Sync");
            }
            assert_eq!(extract_meeting_title("Design review | Microsoft Teams"), "Design review");
            assert_eq!(extract_meeting_title("Untitled"), "Untitled");
        }
    }

    const MIC_CONSENT_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn subkey_names(parent: HKEY, path: &str) -> Vec<String> {
        let mut names = Vec::new();
        let path_w = wide(path);
        let mut key = HKEY::default();
        unsafe {
            if RegOpenKeyExW(parent, PCWSTR(path_w.as_ptr()), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
                return names;
            }
            let mut index = 0;
            loop {
                let mut buf = [0u16; 512];
                let mut len = buf.len() as u32;
                let status = RegEnumKeyExW(
                    key,
                    index,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                );
                if status != ERROR_SUCCESS {
                    break;
                }
                names.push(String::from_utf16_lossy(&buf[..len as usize]));
                index += 1;
            }
            let _ = RegCloseKey(key);
        }
        names
    }

    fn read_qword(path: &str, value: &str) -> Option<u64> {
        let path_w = wide(path);
        let value_w = wide(value);
        let mut data: u64 = 0;
        let mut size = std::mem::size_of::<u64>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(path_w.as_ptr()),
                PCWSTR(value_w.as_ptr()),
                RRF_RT_REG_QWORD,
                None,
                Some(&mut data as *mut u64 as *mut core::ffi::c_void),
                Some(&mut size),
            )
        };
        (status == ERROR_SUCCESS).then_some(data)
    }

    /// Whether Teams currently holds the microphone, based on the Windows
    /// privacy usage records (the same data behind the taskbar mic icon).
    /// `None` when Windows has no microphone record for Teams at all.
    /// Some Windows builds stop updating these records, so only a positive
    /// answer is trusted.
    pub fn teams_mic_in_use() -> Option<bool> {
        let mut keys: Vec<String> = subkey_names(HKEY_CURRENT_USER, MIC_CONSENT_KEY)
            .into_iter()
            .filter(|name| name.starts_with("MSTeams_"))
            .map(|name| format!(r"{}\{}", MIC_CONSENT_KEY, name))
            .collect();

        // Classic Teams is not a packaged app.
        let non_packaged = format!(r"{}\NonPackaged", MIC_CONSENT_KEY);
        keys.extend(
            subkey_names(HKEY_CURRENT_USER, &non_packaged)
                .into_iter()
                .filter(|name| {
                    let lower = name.to_ascii_lowercase();
                    lower.ends_with("#teams.exe") || lower.ends_with("#ms-teams.exe")
                })
                .map(|name| format!(r"{}\{}", non_packaged, name)),
        );

        let mut found = false;
        for key in keys {
            let Some(start) = read_qword(&key, "LastUsedTimeStart") else {
                continue;
            };
            found = true;
            let stop = read_qword(&key, "LastUsedTimeStop").unwrap_or(0);
            if start > 0 && stop == 0 {
                return Some(true);
            }
        }
        found.then_some(false)
    }

    /// Devices on which Teams has an active audio session.
    #[derive(Debug, Default)]
    pub struct TeamsAudio {
        /// Microphones Teams is capturing from. Teams opens the microphone for
        /// the whole call (also while muted) and closes it when the call ends.
        pub capture_devices: Vec<String>,
        /// Speakers Teams is playing to. Also active for notification sounds,
        /// so only used to report the device.
        pub render_devices: Vec<String>,
    }

    /// Balances a successful `CoInitializeEx` on this thread.
    struct ComGuard(bool);

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// Active audio sessions owned by the given processes, per device.
    pub fn teams_audio_sessions(pids: &HashSet<u32>) -> windows::core::Result<TeamsAudio> {
        // A thread already in another apartment can still make these calls.
        let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        Ok(TeamsAudio {
            capture_devices: active_session_devices(&enumerator, eCapture, pids)?,
            render_devices: active_session_devices(&enumerator, eRender, pids)?,
        })
    }

    fn active_session_devices(
        enumerator: &IMMDeviceEnumerator,
        flow: EDataFlow,
        pids: &HashSet<u32>,
    ) -> windows::core::Result<Vec<String>> {
        let mut names = Vec::new();
        unsafe {
            let devices = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..devices.GetCount()? {
                let device = devices.Item(i)?;
                // A device that fails to report its sessions doesn't hide the others.
                let in_use = (|| -> windows::core::Result<bool> {
                    let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
                    let sessions = manager.GetSessionEnumerator()?;
                    for s in 0..sessions.GetCount()? {
                        let session = sessions.GetSession(s)?;
                        if session.GetState()? != AudioSessionStateActive {
                            continue;
                        }
                        let session: IAudioSessionControl2 = session.cast()?;
                        if session.GetProcessId().is_ok_and(|pid| pids.contains(&pid)) {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                })()
                .unwrap_or(false);
                if in_use {
                    let name = device
                        .OpenPropertyStore(STGM_READ)
                        .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                        .map(|value| value.to_string())
                        .unwrap_or_default();
                    names.push(name);
                }
            }
        }
        Ok(names)
    }
}

/// Check whether Teams is currently in a call.
#[cfg(target_os = "windows")]
fn detect_teams_meeting() -> Option<Detection> {
    use std::collections::HashSet;
    use sysinfo::System;

    let mut sys = System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

    let teams_pids: HashSet<u32> = sys
        .processes()
        .iter()
        .filter(|(_, p)| {
            p.name()
                .to_str()
                .map(|n| n.eq_ignore_ascii_case("ms-teams.exe") || n.eq_ignore_ascii_case("teams.exe"))
                .unwrap_or(false)
        })
        .map(|(pid, _)| pid.as_u32())
        .collect();
    if teams_pids.is_empty() {
        return None;
    }

    // Teams plays some audio from its WebView2 child processes.
    let mut audio_pids = teams_pids.clone();
    loop {
        let before = audio_pids.len();
        for (pid, p) in sys.processes() {
            if p.parent().is_some_and(|parent| audio_pids.contains(&parent.as_u32())) {
                audio_pids.insert(pid.as_u32());
            }
        }
        if audio_pids.len() == before {
            break;
        }
    }

    let audio = win::teams_audio_sessions(&audio_pids);
    if let Err(e) = &audio {
        log::debug!("Could not read Teams audio sessions: {}", e);
    }
    let audio = audio.ok();

    let windows = win::find_teams_windows(&teams_pids);
    let meeting_window = windows.iter().find(|w| w.is_meeting);
    let titles: Vec<String> = windows
        .iter()
        .filter(|w| w.is_meeting)
        .map(|w| win::extract_meeting_title(&w.title))
        .collect();

    let in_call = match &audio {
        Some(a) => !a.capture_devices.is_empty(),
        None => win::teams_mic_in_use() == Some(true),
    };
    if in_call {
        let audio = audio.unwrap_or_default();
        return Some(Detection {
            titles,
            rect: meeting_window.or(windows.first()).and_then(|w| w.rect),
            from_audio: true,
            mic_device: audio.capture_devices.into_iter().next(),
            speaker_device: audio.render_devices.into_iter().next(),
        });
    }

    // Window titles alone can stick on unknown Teams views, so they are only
    // used when the audio sessions cannot be read.
    if audio.is_some() {
        return None;
    }
    meeting_window.map(|w| Detection {
        titles,
        rect: w.rect,
        from_audio: false,
        mic_device: None,
        speaker_device: None,
    })
}

#[cfg(not(target_os = "windows"))]
fn detect_teams_meeting() -> Option<Detection> {
    None
}

// ---------------------------------------------------------------------------
// Overlay popup
// ---------------------------------------------------------------------------

const OVERLAY_LABEL: &str = "teams-overlay";
const OVERLAY_WIDTH: f64 = 380.0;
const OVERLAY_HEIGHT: f64 = 160.0;
const OVERLAY_MARGIN: f64 = 16.0;

/// Seconds the "meeting ended" popup counts down before stopping the recording.
const AUTO_STOP_SECS: u64 = 30;

/// Ask the main window to start or stop a recording.
fn request_recording_action<R: Runtime>(app: &AppHandle<R>, action: &str, meeting_title: Option<String>) {
    log::info!("Teams detection requesting recording action: {}", action);
    let _ = app.emit(
        "teams-recording-request",
        serde_json::json!({ "action": action, "meeting_title": meeting_title }),
    );
}

/// Place the overlay in the bottom-right corner of the work area of the monitor
/// showing the Teams meeting (or the primary monitor).
fn position_overlay<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    rect: Option<WindowRect>,
) {
    let monitors = app.available_monitors().unwrap_or_default();
    let monitor = rect
        .and_then(|r| {
            let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            monitors
                .iter()
                .find(|m| {
                    let p = m.position();
                    let s = m.size();
                    cx >= p.x && cx < p.x + s.width as i32 && cy >= p.y && cy < p.y + s.height as i32
                })
                .cloned()
        })
        .or_else(|| app.primary_monitor().ok().flatten())
        .or_else(|| monitors.into_iter().next());

    let Some(monitor) = monitor else {
        return;
    };
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let width = (OVERLAY_WIDTH * scale).round() as i32;
    let height = (OVERLAY_HEIGHT * scale).round() as i32;
    let margin = (OVERLAY_MARGIN * scale).round() as i32;
    let x = area.position.x + area.size.width as i32 - width - margin;
    let y = area.position.y + area.size.height as i32 - height - margin;

    // Move first so a DPI change between monitors doesn't rescale the new size.
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    let _ = window.set_size(tauri::PhysicalSize::new(width as u32, height as u32));
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
}

impl DetectorInner {
    fn show_overlay<R: Runtime>(&mut self, app: &AppHandle<R>, mode: OverlayMode, payload: serde_json::Value) {
        let payload = payload.to_string();

        // Reuse the overlay window once created; showing a hidden webview is
        // instant, while creating one takes a noticeable moment.
        let window = match app.get_webview_window(OVERLAY_LABEL) {
            Some(window) => {
                let _ = window.eval(&format!(
                    "window.__meetilyOverlayShow && window.__meetilyOverlayShow({})",
                    payload
                ));
                window
            }
            None => {
                let built = tauri::WebviewWindowBuilder::new(
                    app,
                    OVERLAY_LABEL,
                    tauri::WebviewUrl::App("teams-overlay.html".into()),
                )
                .title("Meetily")
                .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(false)
                .visible(false)
                // Payload is in place before the page script runs, so the
                // first popup can never come up empty.
                .initialization_script(&format!("window.__MEETILY_OVERLAY_PAYLOAD__ = {};", payload))
                .build();
                match built {
                    Ok(window) => window,
                    Err(e) => {
                        log::error!("Failed to create Teams overlay window: {}", e);
                        return;
                    }
                }
            }
        };

        position_overlay(app, &window, self.meeting_rect);
        let _ = window.set_always_on_top(true);
        let _ = window.show();
        self.overlay = Some(mode);
    }

    fn hide_overlay<R: Runtime>(&mut self, app: &AppHandle<R>) {
        if let Some(window) = app.get_webview_window(OVERLAY_LABEL) {
            let _ = window.hide();
        }
        self.overlay = None;
    }

    fn cancel_auto_stop(&mut self) {
        if let Some(handle) = self.auto_stop.take() {
            handle.abort();
        }
    }

    fn start_auto_stop<R: Runtime>(&mut self, app: &AppHandle<R>) {
        self.cancel_auto_stop();
        let app = app.clone();
        self.auto_stop = Some(tokio::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_secs(AUTO_STOP_SECS)).await;
            let state = app.state::<TeamsDetectorState>();
            let mut inner = state.inner.write().await;
            // Drop (not abort) our own handle: aborting would cancel this task.
            inner.auto_stop.take();
            inner.hide_overlay(&app);
            drop(inner);
            if crate::audio::recording_commands::is_recording().await {
                log::info!("Teams meeting ended {}s ago, stopping recording automatically", AUTO_STOP_SECS);
                request_recording_action(&app, "stop", None);
            }
        }));
    }

    fn reset_meeting(&mut self) {
        self.state = TeamsDetectionState::Idle;
        self.meeting_title = None;
        self.meeting_started_at = None;
        self.meeting_rect = None;
        self.mic_device = None;
        self.speaker_device = None;
        self.devices_stable_polls = 0;
        self.followed_devices = None;
        self.consecutive_detected = 0;
        self.consecutive_absent = 0;
        self.new_title = None;
        self.prompt_after_stop = false;
    }

    /// Whether the call is now another meeting. The old subject must be gone from all Teams
    /// windows and the new one stay for `TITLE_STABLE_POLLS` polls, because other Teams windows
    /// come and go during a call.
    fn title_changed(&mut self, titles: &[String]) -> bool {
        let Some(title) = titles.first() else {
            self.new_title = None;
            return false;
        };
        let Some(current) = &self.meeting_title else {
            self.meeting_title = Some(title.clone());
            return false;
        };
        if titles.contains(current) {
            self.new_title = None;
            return false;
        }
        let polls = match &self.new_title {
            Some((new, polls)) if new == title => polls + 1,
            _ => 1,
        };
        if polls < TITLE_STABLE_POLLS {
            self.new_title = Some((title.clone(), polls));
            return false;
        }
        self.new_title = None;
        self.meeting_title = Some(title.clone());
        true
    }

    fn show_start_prompt<R: Runtime>(&mut self, app: &AppHandle<R>) {
        let display = self.meeting_title.as_deref().unwrap_or("Teams meeting");
        let payload = serde_json::json!({
            "mode": "meeting-detected",
            "title": format!("Teams: {}", display),
            "subtitle": "Would you like to start recording?",
        });
        self.show_overlay(app, OverlayMode::MeetingDetected, payload);
    }

    /// The user went to another meeting. Without an answer the recording goes on.
    fn change_meeting<R: Runtime>(&mut self, app: &AppHandle<R>, recording: bool) {
        log::info!("Teams meeting changed during the call (recording: {})", recording);
        self.meeting_started_at = Some(chrono::Utc::now());
        if recording {
            let display = self.meeting_title.as_deref().unwrap_or("another meeting");
            let payload = serde_json::json!({
                "mode": "meeting-changed",
                "title": format!("Now in: {}", display),
                "subtitle": "Stop and save the recording of the previous meeting?",
            });
            self.show_overlay(app, OverlayMode::MeetingChanged, payload);
        }
    }

    fn confirm_meeting<R: Runtime>(&mut self, app: &AppHandle<R>, recording: bool) {
        let now = chrono::Utc::now();
        self.state = TeamsDetectionState::InMeeting;
        self.meeting_started_at = Some(now);
        self.consecutive_detected = 0;

        let title = self.meeting_title.clone();
        log::info!(
            "Teams meeting confirmed: {} (microphone: {}, speaker: {})",
            title.as_deref().unwrap_or("(untitled)"),
            self.mic_device.as_deref().unwrap_or("unknown"),
            self.speaker_device.as_deref().unwrap_or("unknown")
        );
        let _ = app.emit(
            "teams-meeting-detected",
            serde_json::json!({
                "meeting_title": title,
                "detected_at": now.to_rfc3339(),
                "mic_device": self.mic_device,
                "speaker_device": self.speaker_device,
            }),
        );

        if !recording {
            self.show_start_prompt(app);
        }
    }

    fn end_meeting<R: Runtime>(&mut self, app: &AppHandle<R>, recording: bool) {
        let now = chrono::Utc::now();
        let duration = self
            .meeting_started_at
            .map(|t| (now - t).num_seconds())
            .unwrap_or(0);
        log::info!("Teams meeting ended (duration: {}s)", duration);
        let _ = app.emit(
            "teams-meeting-ended",
            serde_json::json!({ "ended_at": now.to_rfc3339(), "duration_seconds": duration }),
        );
        self.last_ended_at = Some(now);

        if recording {
            self.recorded_title = self.meeting_title.clone();
            self.show_overlay(
                app,
                OverlayMode::MeetingEnded,
                serde_json::json!({
                    "mode": "meeting-ended",
                    "title": format!("Teams meeting ended ({})", format_duration(duration)),
                    "countdown_seconds": AUTO_STOP_SECS,
                }),
            );
            self.start_auto_stop(app);
        } else if self.overlay == Some(OverlayMode::MeetingDetected) {
            // The meeting is over before the start prompt was answered.
            self.hide_overlay(app);
        }
        self.reset_meeting();
    }

    /// Track the devices Teams uses; report switches made during a call.
    fn update_devices<R: Runtime>(&mut self, app: &AppHandle<R>, mic: Option<String>, speaker: Option<String>) {
        let mic = mic.or_else(|| self.mic_device.clone());
        let speaker = speaker.or_else(|| self.speaker_device.clone());
        if mic == self.mic_device && speaker == self.speaker_device {
            return;
        }
        self.mic_device = mic;
        self.speaker_device = speaker;
        self.devices_stable_polls = 0;
        if self.state == TeamsDetectionState::InMeeting {
            log::info!(
                "Teams audio devices changed (microphone: {}, speaker: {})",
                self.mic_device.as_deref().unwrap_or("unknown"),
                self.speaker_device.as_deref().unwrap_or("unknown")
            );
            let _ = app.emit(
                "teams-audio-devices-changed",
                serde_json::json!({ "mic_device": self.mic_device, "speaker_device": self.speaker_device }),
            );
        }
    }

    /// Devices a recording should switch to, once per change: during a call,
    /// after Teams' devices have been stable for `FOLLOW_STABLE_POLLS` polls
    /// (Teams briefly holds two devices at the pre-join screen and while
    /// switching).
    fn follow_request(&mut self, recording: bool) -> Option<(Option<String>, Option<String>)> {
        if !recording {
            self.followed_devices = None;
            return None;
        }
        if self.state != TeamsDetectionState::InMeeting || self.devices_stable_polls < FOLLOW_STABLE_POLLS {
            return None;
        }
        let devices = (self.mic_device.clone(), self.speaker_device.clone());
        if self.followed_devices.as_ref() == Some(&devices) {
            return None;
        }
        self.followed_devices = Some(devices.clone());
        Some(devices)
    }

    fn in_cooldown(&self) -> bool {
        self.last_ended_at
            .map(|ended| (chrono::Utc::now() - ended).num_seconds() < POST_MEETING_COOLDOWN_SECS)
            .unwrap_or(false)
    }

    /// Advance the state machine with one poll result.
    fn step<R: Runtime>(&mut self, app: &AppHandle<R>, detection: Option<Detection>, recording: bool) {
        if !recording {
            self.recorded_title = None;
        }
        match detection {
            Some(d) => {
                self.consecutive_absent = 0;
                match self.state {
                    TeamsDetectionState::InMeeting | TeamsDetectionState::MeetingEnding => {
                        if self.title_changed(&d.titles) {
                            self.change_meeting(app, recording);
                        }
                    }
                    TeamsDetectionState::Idle | TeamsDetectionState::MeetingDetected => {
                        if let Some(title) = d.titles.first() {
                            self.meeting_title = Some(title.clone());
                        }
                    }
                }
                if d.rect.is_some() {
                    self.meeting_rect = d.rect;
                }
                self.update_devices(app, d.mic_device, d.speaker_device);
                self.devices_stable_polls = self.devices_stable_polls.saturating_add(1);
                match self.state {
                    TeamsDetectionState::InMeeting => {}
                    TeamsDetectionState::MeetingEnding => {
                        self.state = TeamsDetectionState::InMeeting;
                    }
                    TeamsDetectionState::Idle | TeamsDetectionState::MeetingDetected => {
                        // The call came back while the stop countdown runs
                        // (e.g. a dropped connection): keep recording. If it is
                        // another meeting, title_changed finds out in the next polls.
                        if self.auto_stop.is_some() {
                            log::info!("Teams call resumed during auto-stop countdown, continuing recording");
                            self.cancel_auto_stop();
                            self.hide_overlay(app);
                            self.state = TeamsDetectionState::InMeeting;
                            self.meeting_started_at = Some(chrono::Utc::now());
                            if let Some(recorded) = self.recorded_title.take() {
                                self.meeting_title = Some(recorded);
                            }
                            return;
                        }
                        // Post-meeting Teams screens look like meetings to the
                        // title heuristic; the audio signal has no such issue.
                        if !d.from_audio && self.in_cooldown() {
                            return;
                        }
                        self.consecutive_detected += 1;
                        if self.consecutive_detected >= START_DEBOUNCE {
                            self.confirm_meeting(app, recording);
                            // "Keep Recording" was chosen when the last meeting ended:
                            // compare with that one in the next polls.
                            if let Some(recorded) = self.recorded_title.take() {
                                self.meeting_title = Some(recorded);
                            }
                        } else {
                            self.state = TeamsDetectionState::MeetingDetected;
                        }
                    }
                }
            }
            None => {
                self.consecutive_detected = 0;
                match self.state {
                    TeamsDetectionState::Idle => {}
                    TeamsDetectionState::MeetingDetected => self.reset_meeting(),
                    TeamsDetectionState::InMeeting | TeamsDetectionState::MeetingEnding => {
                        self.consecutive_absent += 1;
                        if self.consecutive_absent >= END_DEBOUNCE {
                            self.end_meeting(app, recording);
                        } else {
                            self.state = TeamsDetectionState::MeetingEnding;
                        }
                    }
                }
            }
        }

        // Close prompts that no longer apply, e.g. recording was started or
        // stopped from the main window while the popup was showing.
        match self.overlay {
            Some(OverlayMode::MeetingDetected) if recording => self.hide_overlay(app),
            Some(OverlayMode::MeetingEnded) if !recording => {
                self.cancel_auto_stop();
                self.hide_overlay(app);
            }
            Some(OverlayMode::MeetingChanged) if !recording => self.hide_overlay(app),
            _ => {}
        }

        if self.prompt_after_stop && !recording && self.state == TeamsDetectionState::InMeeting {
            self.prompt_after_stop = false;
            self.show_start_prompt(app);
        }
    }
}

fn format_duration(seconds: i64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    if h > 0 {
        format!("{}h {}m", h, m)
    } else {
        format!("{}m", m)
    }
}

// ---------------------------------------------------------------------------
// Background polling loop
// ---------------------------------------------------------------------------

const POLL_INTERVAL_SECS: u64 = 2;
/// Consecutive polls with a call before a meeting is confirmed.
const START_DEBOUNCE: u32 = 2;
/// Consecutive polls without a call before a meeting is considered over.
const END_DEBOUNCE: u32 = 2;
/// Consecutive polls Teams' devices must stay the same before a recording
/// follows them.
const FOLLOW_STABLE_POLLS: u32 = 2;
/// Consecutive polls with another subject before the meeting counts as changed.
const TITLE_STABLE_POLLS: u32 = 3;
/// Seconds to wait after a meeting ends before allowing new detection.
/// Prevents post-meeting Teams screens (summary, feedback) from being
/// falsely detected as a new meeting by the window-title fallback.
const POST_MEETING_COOLDOWN_SECS: i64 = 45;

async fn poll_loop<R: Runtime>(app: AppHandle<R>, state: Arc<RwLock<DetectorInner>>) {
    loop {
        tokio::time::sleep(tokio::time::Duration::from_secs(POLL_INTERVAL_SECS)).await;

        let detection = tokio::task::spawn_blocking(detect_teams_meeting)
            .await
            .unwrap_or(None);
        let recording = crate::audio::recording_commands::is_recording().await;

        let follow = {
            let mut inner = state.write().await;
            inner.step(&app, detection, recording);
            inner.follow_request(recording)
        };
        // Recordings set to "Use Teams setting" move to Teams' devices.
        if let Some((mic, speaker)) = follow {
            crate::audio::recording_commands::follow_teams_devices(&app, mic, speaker);
        }
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn start_teams_detection<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        return Err("Teams meeting detection is only supported on Windows".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        let state = app.state::<TeamsDetectorState>();
        let inner = state.inner.clone();

        let mut guard = inner.write().await;
        if guard.background.handle.is_some() {
            return Ok(()); // already running
        }

        let app_clone = app.clone();
        let inner_clone = state.inner.clone();
        guard.background.start(move |_running, _stop_rx| {
            Box::pin(poll_loop(app_clone, inner_clone))
        });

        log::info!("Teams meeting detection started");
        Ok(())
    }
}

#[tauri::command]
pub async fn stop_teams_detection<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        let state = app.state::<TeamsDetectorState>();
        let mut guard = state.inner.write().await;
        guard.background.stop();
        guard.cancel_auto_stop();
        guard.hide_overlay(&app);
        guard.reset_meeting();
        guard.last_ended_at = None;
        log::info!("Teams meeting detection stopped");
        Ok(())
    }
}

/// Button actions from the overlay popup.
#[tauri::command]
pub async fn teams_overlay_action<R: Runtime>(app: AppHandle<R>, action: String) -> Result<(), String> {
    let state = app.state::<TeamsDetectorState>();
    let mut guard = state.inner.write().await;
    let meeting_title = guard.meeting_title.clone();
    if action == "stop-recording" && guard.overlay == Some(OverlayMode::MeetingChanged) {
        guard.prompt_after_stop = true;
    }
    guard.cancel_auto_stop();
    guard.hide_overlay(&app);
    drop(guard);

    match action.as_str() {
        "start-recording" => request_recording_action(&app, "start", meeting_title),
        "stop-recording" => request_recording_action(&app, "stop", None),
        "keep-recording" | "dismiss" => {}
        other => return Err(format!("Unknown Teams overlay action: {}", other)),
    }
    Ok(())
}

#[tauri::command]
pub async fn get_teams_detection_status<R: Runtime>(
    app: AppHandle<R>,
) -> Result<serde_json::Value, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        return Ok(serde_json::json!({
            "state": "Idle",
            "meeting_title": null,
            "supported": false,
        }));
    }

    #[cfg(target_os = "windows")]
    {
        let state = app.state::<TeamsDetectorState>();
        let guard = state.inner.read().await;
        Ok(serde_json::json!({
            "state": guard.state,
            "meeting_title": guard.meeting_title,
            "mic_device": guard.mic_device,
            "speaker_device": guard.speaker_device,
            "supported": true,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_meeting(title: Option<&str>) -> DetectorInner {
        DetectorInner {
            state: TeamsDetectionState::InMeeting,
            meeting_title: title.map(str::to_string),
            ..Default::default()
        }
    }

    /// Polls after which the meeting counted as changed.
    fn changes(inner: &mut DetectorInner, polls: &[&[&str]]) -> Vec<usize> {
        (1..)
            .zip(polls)
            .filter(|(_, titles)| {
                let titles: Vec<String> = titles.iter().map(|t| t.to_string()).collect();
                inner.title_changed(&titles)
            })
            .map(|(poll, _)| poll)
            .collect()
    }

    #[test]
    fn another_meeting_is_reported_once_when_its_title_stays() {
        let mut inner = in_meeting(Some("A"));
        assert_eq!(changes(&mut inner, &[&["A"], &["B"], &["B"], &["B"], &["B"]]), [4]);
        assert_eq!(inner.meeting_title.as_deref(), Some("B"));
    }

    #[test]
    fn other_teams_windows_do_not_count_as_another_meeting() {
        let mut inner = in_meeting(Some("A"));
        let polls: &[&[&str]] = &[
            &["Chat", "A"], &["Chat", "A"], &["Chat", "A"], // a window on top of the meeting
            &["B"], &["B"], &["A"], &["B"], &["B"],         // never there long enough
            &[], &["B"], &["B"],                            // no readable title in between
        ];
        assert!(changes(&mut inner, polls).is_empty());
        assert_eq!(inner.meeting_title.as_deref(), Some("A"));
    }

    #[test]
    fn a_title_that_appears_late_is_not_another_meeting() {
        let mut inner = in_meeting(None);
        assert!(changes(&mut inner, &[&[], &["A"], &["A"], &["A"], &["A"]]).is_empty());
        assert_eq!(inner.meeting_title.as_deref(), Some("A"));
    }
}
