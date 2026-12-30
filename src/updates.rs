use crate::tr;
use eframe::egui;
use serde::Deserialize;
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const DEFAULT_UPDATE_URL: &str = "https://freeloid.com/api/v1/latest";
const LOCAL_UPDATE_URL: &str = "http://127.0.0.1:60404/api/v1/latest";
const PROGRESS_INTERVAL_BYTES: u64 = 256 * 1024;
const PROGRESS_INTERVAL_TIME: Duration = Duration::from_millis(100);
const MAX_REDIRECTS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: u32,
    pub tag: String,
    pub download_url: String,
    pub release_url: Option<String>,
    pub release_notes: Option<String>,
    pub size: Option<u64>,
    pub local_transport: bool,
}

#[derive(Deserialize)]
struct LatestResponse {
    version: u32,
    #[serde(default)]
    tag: String,
    download_url: String,
    #[serde(default)]
    release_url: Option<String>,
    #[serde(default)]
    release_notes: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

pub fn app_version() -> u32 {
    env!("FREELOID_VERSION")
        .parse()
        .expect("FREELOID_VERSION must be a positive integer")
}

fn update_urls() -> Vec<(String, bool)> {
    if let Ok(value) = env::var("FREELOID_UPDATE_URL") {
        let value = value.trim();
        if !value.is_empty() {
            return vec![(value.to_owned(), false)];
        }
    }
    vec![
        (LOCAL_UPDATE_URL.to_owned(), true),
        (DEFAULT_UPDATE_URL.to_owned(), false),
    ]
}

fn platform_name() -> Option<&'static str> {
    match env::consts::OS {
        "linux" => Some("linux"),
        "windows" => Some("windows"),
        _ => None,
    }
}

fn parse_latest_response_with_transport(
    body: &str,
    current: u32,
    local_transport: bool,
) -> Result<Option<UpdateInfo>, String> {
    let payload: LatestResponse = serde_json::from_str(body).map_err(|error| {
        tr!(
            "update.invalid_response",
            "invalid update response: {error}",
            error = error
        )
    })?;
    let download_url = payload.download_url.trim().to_owned();
    if download_url.is_empty() {
        return Err(tr!(
            "update.empty_url",
            "update response has an empty download URL"
        ));
    }
    if !(download_url.starts_with("https://") || download_url.starts_with("http://")) {
        return Err(tr!(
            "update.unsupported_url",
            "update response has an unsupported download URL"
        ));
    }
    let info = UpdateInfo {
        version: payload.version,
        tag: payload.tag,
        download_url,
        release_url: payload
            .release_url
            .map(|url| url.trim().to_owned())
            .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
        release_notes: payload
            .release_notes
            .map(|notes| notes.trim().to_owned())
            .filter(|notes| !notes.is_empty()),
        size: payload.size.filter(|size| *size > 0),
        local_transport,
    };
    Ok((info.version > current).then_some(info))
}

#[cfg(test)]
fn parse_latest_response(body: &str, current: u32) -> Result<Option<UpdateInfo>, String> {
    parse_latest_response_with_transport(body, current, false)
}

fn check_for_update_at(
    url: &str,
    local_transport: bool,
    current: u32,
    platform: &str,
) -> Result<Option<UpdateInfo>, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_millis(if local_transport {
            500
        } else {
            3000
        }))
        .timeout(if local_transport {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(5)
        })
        .build()
        .map_err(|error| {
            tr!(
                "common.http_client_failed",
                "could not create HTTP client: {error}",
                error = error
            )
        })?;
    let response = client
        .get(url)
        .query(&[
            ("platform", platform),
            ("arch", env::consts::ARCH),
            ("channel", "stable"),
        ])
        .header("Accept", "application/json")
        .header("Accept-Encoding", "identity")
        .header("User-Agent", format!("Freeloid/{}", app_version()))
        .send()
        .map_err(|error| {
            tr!(
                "common.network_error",
                "network error: {error}",
                error = error
            )
        })?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(tr!(
            "common.http_error",
            "server returned HTTP {status}",
            status = response.status()
        ));
    }
    let body = response.text().map_err(|error| {
        tr!(
            "common.read_response_failed",
            "could not read response: {error}",
            error = error
        )
    })?;
    parse_latest_response_with_transport(&body, current, local_transport)
}

pub fn check_for_update(current: u32) -> Result<Option<UpdateInfo>, String> {
    if env::var_os("FREELOID_DISABLE_UPDATE_CHECK").is_some() {
        return Ok(None);
    }
    let Some(platform) = platform_name() else {
        return Ok(None);
    };
    let mut last_error = None;
    for (url, local_transport) in update_urls() {
        match check_for_update_at(&url, local_transport, current, platform) {
            Ok(result) => return Ok(result),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| tr!("update.no_server", "no update server available")))
}

fn open_external_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(tr!(
            "update.non_http_url",
            "refusing to open a non-HTTP URL"
        ));
    }
    let mut command = if cfg!(target_os = "windows") {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(url);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn executable_magic_matches(platform: &str, header: &[u8]) -> bool {
    if header.len() < 4 {
        return false;
    }
    match platform {
        "linux" => &header[..4] == b"\x7fELF",
        "windows" => &header[..2] == b"MZ",
        "macos" => matches!(
            [header[0], header[1], header[2], header[3]],
            [0xFE, 0xED, 0xFA, 0xCE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCE, 0xFA, 0xED, 0xFE]
                | [0xCF, 0xFA, 0xED, 0xFE]
                | [0xCA, 0xFE, 0xBA, 0xBE]
                | [0xBE, 0xBA, 0xFE, 0xCA]
        ),
        _ => false,
    }
}

fn map_local_transport_url(url: &str) -> String {
    for (public, local) in [
        ("https://freeloid.com", "http://127.0.0.1:60404"),
        ("https://www.freeloid.com", "http://127.0.0.1:60404"),
        ("https://git.freeloid.com", "http://127.0.0.1:60403"),
    ] {
        if url == public {
            return local.to_owned();
        }
        if let Some(rest) = url.strip_prefix(public)
            && (rest.starts_with('/') || rest.starts_with('?'))
        {
            return format!("{local}{rest}");
        }
    }
    url.to_owned()
}

fn open_download_stream(info: &UpdateInfo) -> Result<reqwest::blocking::Response, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| {
            tr!(
                "common.http_client_failed",
                "could not create HTTP client: {error}",
                error = error
            )
        })?;
    let mut current_url = if info.local_transport {
        map_local_transport_url(&info.download_url)
    } else {
        info.download_url.clone()
    };
    for _ in 0..=MAX_REDIRECTS {
        let mut request = client
            .get(&current_url)
            .header("Accept", "application/octet-stream")
            .header("Accept-Encoding", "identity")
            .header("User-Agent", format!("Freeloid/{}", app_version()));
        if info.local_transport && current_url.starts_with("http://127.0.0.1:60403/") {
            request = request.header("Host", "git.freeloid.com");
        }
        let response = request.send().map_err(|error| {
            tr!(
                "common.download_failed",
                "download failed: {error}",
                error = error
            )
        })?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| {
                    tr!(
                        "update.redirect_no_location",
                        "download redirect had no Location header"
                    )
                })?;
            let base = reqwest::Url::parse(&current_url).map_err(|error| {
                tr!(
                    "update.invalid_download_url",
                    "invalid download URL: {error}",
                    error = error
                )
            })?;
            let next = base
                .join(location)
                .map_err(|error| {
                    tr!(
                        "update.invalid_redirect_url",
                        "invalid redirect URL: {error}",
                        error = error
                    )
                })?
                .to_string();
            let mapped = if info.local_transport {
                map_local_transport_url(&next)
            } else {
                next
            };
            if mapped == current_url {
                return Err(tr!("update.redirect_loop", "download redirect loop"));
            }
            current_url = mapped;
            continue;
        }
        if !status.is_success() {
            return Err(tr!(
                "common.download_http_failed",
                "download failed: HTTP {status}",
                status = status
            ));
        }
        return Ok(response);
    }
    Err(tr!(
        "update.too_many_redirects",
        "too many download redirects"
    ))
}

fn download_update_to_file(
    info: &UpdateInfo,
    destination: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            tr!(
                "update.create_folder_failed",
                "could not create update folder: {error}",
                error = error
            )
        })?;
    }
    let mut response = open_download_stream(info)?;
    let expected = response.content_length().or(info.size);
    let platform = platform_name().unwrap_or("");
    let mut file = fs::File::create(destination).map_err(|error| {
        tr!(
            "update.create_file_failed",
            "could not create update file: {error}",
            error = error
        )
    })?;
    progress(0, expected);
    let mut downloaded = 0u64;
    let mut last_bytes = 0u64;
    let mut last_report = Instant::now();
    let mut buffer = [0u8; 64 * 1024];
    let result = (|| -> Result<(), String> {
        loop {
            let read = response.read(&mut buffer).map_err(|error| {
                tr!(
                    "common.download_failed",
                    "download failed: {error}",
                    error = error
                )
            })?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read]).map_err(|error| {
                tr!(
                    "update.write_file_failed",
                    "could not write update file: {error}",
                    error = error
                )
            })?;
            downloaded += read as u64;
            let now = Instant::now();
            if downloaded - last_bytes >= PROGRESS_INTERVAL_BYTES
                || now.duration_since(last_report) >= PROGRESS_INTERVAL_TIME
            {
                progress(downloaded, expected);
                last_bytes = downloaded;
                last_report = now;
            }
        }
        file.flush().map_err(|error| {
            tr!(
                "update.flush_file_failed",
                "could not flush update file: {error}",
                error = error
            )
        })?;
        if let Some(expected_size) = expected
            && downloaded != expected_size
        {
            return Err(tr!(
                "update.download_incomplete",
                "download is incomplete: got {downloaded} of {expected} bytes",
                downloaded = downloaded,
                expected = expected_size
            ));
        }
        if downloaded == 0 {
            return Err(tr!(
                "update.empty_download",
                "downloaded update file is empty"
            ));
        }
        Ok(())
    })();
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    let mut header = [0u8; 4];
    let header_result = (|| -> Result<(), String> {
        let mut handle = fs::File::open(destination).map_err(|error| {
            tr!(
                "update.read_file_failed",
                "could not read update file: {error}",
                error = error
            )
        })?;
        let _ = handle.read(&mut header).map_err(|error| {
            tr!(
                "update.read_file_failed",
                "could not read update file: {error}",
                error = error
            )
        })?;
        Ok(())
    })();
    if let Err(error) = header_result {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    if !executable_magic_matches(platform, &header) {
        let _ = fs::remove_file(destination);
        let platform = if platform.is_empty() {
            tr!("update.supported_platform", "supported")
        } else {
            platform.to_owned()
        };
        return Err(tr!(
            "update.invalid_binary",
            "downloaded file is not a valid {platform} executable",
            platform = platform
        ));
    }
    progress(downloaded, expected);
    Ok(())
}

fn staging_path(version: u32) -> Result<PathBuf, String> {
    let directory = crate::app_assets::freeloid_data_dir().join("updates");
    fs::create_dir_all(&directory).map_err(|error| {
        tr!(
            "update.windows_folder_failed",
            "could not create updates folder: {error}",
            error = error
        )
    })?;
    Ok(directory.join(format!(
        "freeloid-{}-{}.download",
        version,
        std::process::id()
    )))
}

#[cfg(unix)]
fn replace_unix_executable(staged: &Path, target: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let parent = target.parent().ok_or_else(|| {
        tr!(
            "update.no_parent_folder",
            "current executable has no parent folder"
        )
    })?;
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("freeloid");
    let temporary = parent.join(format!(".{file_name}.update-{}", std::process::id()));
    let result = (|| -> Result<(), String> {
        fs::copy(staged, &temporary).map_err(|error| {
            tr!(
                "update.copy_failed",
                "could not copy update next to executable: {error}",
                error = error
            )
        })?;
        let permissions = fs::metadata(target)
            .map(|metadata| metadata.permissions())
            .unwrap_or_else(|_| fs::Permissions::from_mode(0o755));
        fs::set_permissions(&temporary, permissions).map_err(|error| {
            tr!(
                "update.permissions_failed",
                "could not set executable permissions: {error}",
                error = error
            )
        })?;
        fs::rename(&temporary, target).map_err(|error| {
            tr!(
                "update.replace_failed",
                "could not replace executable: {error}",
                error = error
            )
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(unix)]
fn spawn_unix_relaunch(target: &Path) -> Result<(), String> {
    use std::ffi::OsString;

    let pid = std::process::id().to_string();
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg("pid=\"$1\"; shift; while kill -0 \"$pid\" 2>/dev/null; do sleep 0.1; done; exec \"$@\"")
        .arg("freeloid-update")
        .arg(pid)
        .arg(target)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().map(|_| ()).map_err(|error| {
        tr!(
            "update.schedule_restart_failed",
            "could not schedule restart: {error}",
            error = error
        )
    })
}

#[cfg(unix)]
fn apply_update(staged: &Path, target: &Path) -> Result<(), String> {
    replace_unix_executable(staged, target)?;
    let _ = fs::remove_file(staged);
    spawn_unix_relaunch(target)
}

#[cfg(target_os = "windows")]
fn batch_escape(value: &str) -> String {
    value.replace('%', "%%")
}

#[cfg(target_os = "windows")]
fn batch_quote_argument(value: &std::ffi::OsStr) -> String {
    let text = batch_escape(&value.to_string_lossy()).replace('"', "\\\"");
    format!("\"{text}\"")
}

#[cfg(target_os = "windows")]
fn apply_update(staged: &Path, target: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let directory = crate::app_assets::freeloid_data_dir().join("updates");
    fs::create_dir_all(&directory).map_err(|error| {
        tr!(
            "update.windows_folder_failed",
            "could not create updates folder: {error}",
            error = error
        )
    })?;
    let script_path = directory.join(format!("install-{}.cmd", std::process::id()));
    let target_text = batch_escape(&target.to_string_lossy());
    let staged_text = batch_escape(&staged.to_string_lossy());
    let arguments = env::args_os()
        .skip(1)
        .map(|arg| batch_quote_argument(&arg))
        .collect::<Vec<_>>()
        .join(" ");
    let script = format!(
        "@echo off\r\n\
         setlocal\r\n\
         set \"FREELOID_PID={pid}\"\r\n\
         set \"FREELOID_TARGET={target}\"\r\n\
         set \"FREELOID_NEW={staged}\"\r\n\
         set /a TRIES=0\r\n\
         :wait\r\n\
         tasklist /FI \"PID eq %FREELOID_PID%\" 2>nul | find \"%FREELOID_PID%\" >nul\r\n\
         if not errorlevel 1 (\r\n\
           ping -n 2 127.0.0.1 >nul\r\n\
           goto wait\r\n\
         )\r\n\
         :replace\r\n\
         copy /Y \"%FREELOID_NEW%\" \"%FREELOID_TARGET%\" >nul\r\n\
         if not errorlevel 1 goto launch\r\n\
         set /a TRIES+=1\r\n\
         if %TRIES% GEQ 60 exit /b 1\r\n\
         ping -n 2 127.0.0.1 >nul\r\n\
         goto replace\r\n\
         :launch\r\n\
         del \"%FREELOID_NEW%\" >nul 2>nul\r\n\
         start \"\" \"%FREELOID_TARGET%\" {arguments}\r\n\
         del \"%~f0\" >nul 2>nul\r\n",
        pid = std::process::id(),
        target = target_text,
        staged = staged_text,
        arguments = arguments,
    );
    fs::write(&script_path, script).map_err(|error| {
        tr!(
            "update.windows_script_failed",
            "could not write Windows updater script: {error}",
            error = error
        )
    })?;
    Command::new("cmd.exe")
        .arg("/D")
        .arg("/C")
        .arg(&script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|error| {
            tr!(
                "update.windows_start_failed",
                "could not start Windows updater: {error}",
                error = error
            )
        })
}

#[cfg(not(any(unix, target_os = "windows")))]
fn apply_update(_staged: &Path, _target: &Path) -> Result<(), String> {
    Err(tr!(
        "update.unsupported_platform",
        "automatic updates are not supported on this platform"
    ))
}

fn perform_update(
    info: &UpdateInfo,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let target = env::current_exe().map_err(|error| {
        tr!(
            "update.locate_exe_failed",
            "could not locate current executable: {error}",
            error = error
        )
    })?;
    let staged = staging_path(info.version)?;
    if let Err(error) = download_update_to_file(info, &staged, progress) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    if let Err(error) = apply_update(&staged, &target) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    Ok(())
}

enum InstallMessage {
    Progress { downloaded: u64, total: Option<u64> },
    Finished(Result<(), String>),
}

enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading {
        info: UpdateInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Restarting,
    Error(String),
}

impl Default for UpdateState {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Default)]
pub struct UpdateChecker {
    receiver: Option<Receiver<Result<Option<UpdateInfo>, String>>>,
    install_receiver: Option<Receiver<InstallMessage>>,
    state: UpdateState,
    window_open: bool,
    manual_pending: bool,
    restart_requested: bool,
    fallback_download_url: Option<String>,
}

impl UpdateChecker {
    pub fn start(&mut self, manual: bool) {
        if self.install_receiver.is_some() {
            return;
        }
        if self.receiver.is_some() {
            self.manual_pending |= manual;
            if manual {
                self.state = UpdateState::Checking;
            }
            return;
        }
        self.manual_pending = manual;
        self.fallback_download_url = None;
        self.state = UpdateState::Checking;
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        crate::platform::spawn_worker("update-check", move || {
            crate::platform::delay_automatic_update_check(manual);
            let result = check_for_update(app_version());
            let _ = sender.send(result);
        });
    }

    pub fn open_window(&mut self) {
        self.window_open = true;
        if self.install_receiver.is_none() {
            self.start(true);
        }
    }

    pub fn take_restart_request(&mut self) -> bool {
        let requested = self.restart_requested;
        self.restart_requested = false;
        requested
    }

    fn start_install(&mut self, info: UpdateInfo) {
        if self.install_receiver.is_some() {
            return;
        }
        self.fallback_download_url = Some(info.download_url.clone());
        self.state = UpdateState::Downloading {
            info: info.clone(),
            downloaded: 0,
            total: info.size,
        };
        let (sender, receiver) = mpsc::channel();
        self.install_receiver = Some(receiver);
        crate::platform::spawn_worker("update-install", move || {
            let mut last_sent = 0u64;
            let result = perform_update(&info, &mut |downloaded, total| {
                if downloaded == 0 || downloaded - last_sent >= PROGRESS_INTERVAL_BYTES {
                    last_sent = downloaded;
                    let _ = sender.send(InstallMessage::Progress { downloaded, total });
                }
            });
            let _ = sender.send(InstallMessage::Finished(result));
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context, status: &mut String) {
        if let Some(receiver) = self.receiver.as_ref() {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(tr!(
                    "update.check_worker_stopped",
                    "update check worker stopped"
                ))),
            };
            if let Some(result) = result {
                self.receiver = None;
                let manual = std::mem::take(&mut self.manual_pending);
                match result {
                    Ok(Some(info)) => {
                        *status = tr!(
                            "update.available_status",
                            "Update available: Freeloid {version}",
                            version = info.version
                        );
                        self.state = UpdateState::Available(info);
                        self.window_open = true;
                    }
                    Ok(None) => {
                        if manual {
                            *status = tr!(
                                "update.up_to_date_status",
                                "Freeloid is up to date (version {version})",
                                version = app_version()
                            );
                        }
                        self.state = UpdateState::UpToDate;
                    }
                    Err(error) => {
                        if manual {
                            *status = tr!("update.check_failed_status", "Update check failed");
                        }
                        if self.window_open || manual {
                            self.state = UpdateState::Error(error);
                        } else {
                            self.state = UpdateState::Idle;
                        }
                    }
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if let Some(receiver) = self.install_receiver.take() {
            let mut finished = None;
            for _ in 0..128 {
                match receiver.try_recv() {
                    Ok(InstallMessage::Progress { downloaded, total }) => {
                        if let UpdateState::Downloading {
                            downloaded: current_downloaded,
                            total: current_total,
                            ..
                        } = &mut self.state
                        {
                            *current_downloaded = downloaded;
                            if total.is_some() {
                                *current_total = total;
                            }
                        }
                    }
                    Ok(InstallMessage::Finished(result)) => {
                        finished = Some(result);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = Some(Err(tr!("update.worker_stopped", "update worker stopped")));
                        break;
                    }
                }
            }
            if let Some(result) = finished {
                match result {
                    Ok(()) => {
                        self.state = UpdateState::Restarting;
                        self.restart_requested = true;
                        *status = tr!(
                            "update.restarting_status",
                            "Restarting Freeloid to finish update…"
                        );
                    }
                    Err(error) => {
                        *status = tr!(
                            "update.failed_status",
                            "Update failed: {error}",
                            error = error
                        );
                        self.state = UpdateState::Error(error);
                    }
                }
            } else {
                self.install_receiver = Some(receiver);
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
    }

    pub fn show_window(&mut self, ctx: &egui::Context, status: &mut String) {
        if !self.window_open {
            return;
        }
        let mut close = false;
        let mut request_check = false;
        let mut install_request: Option<UpdateInfo> = None;
        let mut external_url = None;
        let accent = egui::Color32::from_rgb(0xE2, 0x2F, 0x4C);
        let muted = egui::Color32::from_gray(165);
        let panel_fill = egui::Color32::from_rgb(29, 30, 35);
        let panel_line = egui::Color32::from_gray(65);
        egui::Window::new(tr!("update.title", "Updates"))
            .id(egui::Id::unique("updates_modal"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_size(egui::vec2(640., 620.))
            .min_size(egui::vec2(500., 380.))
            .show(ctx, |ui| {
                ui.set_min_width(480.);
                ui.spacing_mut().item_spacing.y = 8.;
                ui.horizontal(|ui| {
                    ui.heading(
                        egui::RichText::new(tr!("update.title", "Updates"))
                            .size(22.)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let button_size = egui::vec2(34., 34.);
                        if ui
                            .add_sized(
                                button_size,
                                egui::Button::new(egui::RichText::new("×").size(24.))
                                    .corner_radius(egui::CornerRadius::same(7)),
                            )
                            .on_hover_text(tr!("common.close", "Close"))
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                ui.separator();
                ui.label(
                    egui::RichText::new(tr!(
                        "update.installed_version",
                        "Installed version: {version}",
                        version = app_version()
                    ))
                    .color(muted),
                );
                ui.add_space(4.);
                match &self.state {
                    UpdateState::Idle => {
                        ui.label(tr!(
                            "update.idle_hint",
                            "Check for the newest Freeloid release."
                        ));
                    }
                    UpdateState::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!("update.checking", "Checking for updates…"));
                        });
                    }
                    UpdateState::UpToDate => {
                        ui.label(
                            egui::RichText::new(tr!(
                                "update.latest_version",
                                "You're using the latest version ({version}).",
                                version = app_version()
                            ))
                            .strong()
                            .size(15.5),
                        );
                    }
                    UpdateState::Available(info) => {
                        ui.label(
                            egui::RichText::new(tr!(
                                "update.version_available",
                                "Version {version} is available.",
                                version = info.version
                            ))
                            .strong()
                            .size(17.5),
                        );
                        ui.label(tr!(
                            "update.installed_new",
                            "Installed: {installed}. New build: {new}.",
                            installed = app_version(),
                            new = info.version
                        ));
                        if let Some(size) = info.size {
                            ui.label(tr!(
                                "update.download_size",
                                "Download size: {size} MB",
                                size = format!("{:.1}", size as f64 / (1024. * 1024.))
                            ));
                        }
                        if let Some(notes) = info.release_notes.as_deref()
                            && !notes.trim().is_empty()
                        {
                            ui.add_space(4.);
                            ui.label(
                                egui::RichText::new(tr!("update.whats_new", "What's new"))
                                    .strong()
                                    .size(15.),
                            );
                            let notes_height = (ui.available_height() - 160.).max(140.);
                            egui::Frame::new()
                                .fill(panel_fill)
                                .stroke(egui::Stroke::new(1., panel_line))
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(egui::Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    egui::ScrollArea::vertical()
                                        .id_salt("update_release_notes_scroll")
                                        .max_height(notes_height)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(notes).size(13.5),
                                                )
                                                .wrap(),
                                            );
                                        });
                                });
                        }
                        ui.add_space(4.);
                        ui.label(
                            egui::RichText::new(tr!(
                                "update.update_and_restart_info",
                                "Update and restart downloads the new build, replaces the app and restarts Freeloid."
                            ))
                            .size(12.5)
                            .color(muted),
                        );
                        ui.add_space(4.);
                        ui.horizontal_wrapped(|ui| {
                            let update_button = egui::Button::new(
                                egui::RichText::new(tr!(
                                    "update.update_and_restart_button",
                                    "Update and restart"
                                ))
                                .strong()
                                .size(15.)
                                .color(egui::Color32::WHITE),
                            )
                            .fill(accent)
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(egui::vec2(220., 44.));
                            if ui.add(update_button).clicked() {
                                install_request = Some(info.clone());
                            }
                            if ui
                                .add(
                                    egui::Button::new(tr!(
                                        "update.download_page",
                                        "Download page"
                                    ))
                                    .min_size(egui::vec2(120., 36.)),
                                )
                                .clicked()
                            {
                                external_url = Some(info.download_url.clone());
                            }
                            if info.release_url.is_some()
                                && ui
                                    .add(
                                        egui::Button::new(tr!(
                                            "update.release_notes",
                                            "Release notes"
                                        ))
                                        .min_size(egui::vec2(120., 36.)),
                                    )
                                    .clicked()
                            {
                                external_url = info.release_url.clone();
                            }
                        });
                    }
                    UpdateState::Downloading {
                        info,
                        downloaded,
                        total,
                    } => {
                        ui.label(
                            egui::RichText::new(tr!(
                                "update.downloading",
                                "Downloading Freeloid {version}…",
                                version = info.version
                            ))
                            .strong()
                            .size(17.),
                        );
                        let fraction = total
                            .as_ref()
                            .filter(|value| **value > 0)
                            .map(|value| (*downloaded as f32 / *value as f32).clamp(0., 1.))
                            .unwrap_or(0.);
                        let width = ui.available_width().clamp(120., 520.);
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .show_percentage()
                                .desired_width(width),
                        );
                        if let Some(total) = total {
                            ui.label(tr!(
                                "update.progress_mb",
                                "{downloaded} / {total} MB",
                                downloaded = format!("{:.1}", *downloaded as f64 / (1024. * 1024.)),
                                total = format!("{:.1}", *total as f64 / (1024. * 1024.))
                            ));
                        } else {
                            ui.label(tr!(
                                "update.downloaded_mb",
                                "{size} MB downloaded",
                                size = format!("{:.1}", *downloaded as f64 / (1024. * 1024.))
                            ));
                        }
                        ui.label(
                            egui::RichText::new(tr!(
                                "update.restart_automatically",
                                "Freeloid will restart automatically when the update is ready."
                            ))
                            .size(12.5)
                            .color(muted),
                        );
                    }
                    UpdateState::Restarting => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!(
                                "update.installed_restarting",
                                "Update installed. Restarting Freeloid…"
                            ));
                        });
                    }
                    UpdateState::Error(error) => {
                        ui.colored_label(
                            egui::Color32::from_rgb(0xF2, 0xC9, 0x4C),
                            tr!("update.could_not_update", "Could not update Freeloid."),
                        );
                        ui.add_space(4.);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(error)
                                    .size(12.5)
                                    .color(egui::Color32::from_gray(200)),
                            )
                            .wrap(),
                        );
                        if let Some(url) = self.fallback_download_url.as_deref() {
                            ui.add_space(6.);
                            if ui
                                .add(
                                    egui::Button::new(tr!(
                                        "update.open_download_page",
                                        "Open download page"
                                    ))
                                    .min_size(egui::vec2(160., 36.)),
                                )
                                .clicked()
                            {
                                external_url = Some(url.to_owned());
                            }
                        }
                    }
                }
                ui.add_space(8.);
                ui.separator();
                ui.add_space(4.);
                let busy = matches!(
                    self.state,
                    UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Restarting
                );
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !busy && self.install_receiver.is_none(),
                            egui::Button::new(tr!(
                                "update.check_button",
                                "Check for updates"
                            ))
                            .min_size(egui::vec2(170., 36.)),
                        )
                        .clicked()
                    {
                        request_check = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(tr!("common.close", "Close"))
                                    .min_size(egui::vec2(110., 36.)),
                            )
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if let Some(url) = external_url
            && let Err(error) = open_external_url(&url)
        {
            *status = tr!(
                "update.open_page_failed",
                "Could not open download page: {error}",
                error = error
            );
        }
        if request_check {
            self.start(true);
            *status = tr!("update.checking_status", "Checking for updates…");
        }
        if let Some(info) = install_request {
            *status = tr!(
                "update.downloading_status",
                "Downloading Freeloid {version}…",
                version = info.version
            );
            self.start_install(info);
        }
        if close {
            self.window_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn update_versions_compare_as_plain_integers() {
        let current = app_version();
        assert!(current >= 1);
        let next = current + 1;
        let newer = parse_latest_response(
            &format!(
                r#"{{"version": {next}, "tag": "v{next}", "download_url": "https://freeloid.com/download/linux-latest", "size": 1234}}"#
            ),
            current,
        )
        .unwrap()
        .unwrap();
        assert_eq!(newer.version, next);
        assert_eq!(newer.size, Some(1234));
        assert!(
            parse_latest_response(
                &format!(
                    r#"{{"version": {current}, "tag": "v{current}", "download_url": "https://freeloid.com/download/linux-latest"}}"#
                ),
                current,
            )
            .unwrap()
            .is_none()
        );
        assert!(
            parse_latest_response(
                r#"{"version": 123, "tag": "v123", "download_url": "https://freeloid.com/download/linux-latest"}"#,
                current,
            )
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn updates_window_has_roomy_default_size() {
        let mut checker = UpdateChecker {
            window_open: true,
            state: UpdateState::Available(UpdateInfo {
                version: app_version() + 1,
                tag: format!("v{}", app_version() + 1),
                download_url: "https://freeloid.com/download/linux-latest".into(),
                release_url: None,
                release_notes: Some(
                    (1..=25)
                        .map(|index| format!("Change {index}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                size: Some(42 * 1024 * 1024),
                local_transport: false,
            }),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280., 900.));
        let mut status = String::new();
        let mut rect = None;
        for frame in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 / 60.),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                checker.show_window(ui.ctx(), &mut status);
            });
            output.textures_delta.clear();
            rect = ctx.memory(|m| m.area_rect(egui::Id::unique("updates_modal")));
        }
        let rect = rect.expect("updates window should be visible");
        assert!(
            rect.width() >= 600. && rect.height() >= 580.,
            "updates window should be roomy by default: {rect:?}"
        );
    }

    #[test]
    fn update_response_rejects_bad_download_urls() {
        assert!(
            parse_latest_response(
                r#"{"version": 2, "download_url": "javascript:alert(1)"}"#,
                1
            )
            .is_err()
        );
        assert!(parse_latest_response(r#"{"version": 2}"#, 1).is_err());
    }

    #[test]
    fn executable_magic_is_checked_per_os() {
        assert!(executable_magic_matches("linux", b"\x7fELFrest"));
        assert!(!executable_magic_matches("linux", b"MZrest"));
        assert!(executable_magic_matches("windows", b"MZrest"));
        assert!(!executable_magic_matches("windows", b"<html"));
        assert!(executable_magic_matches("macos", b"\xcf\xfa\xed\xfe"));
        assert!(!executable_magic_matches("linux", b"<htm"));
    }

    #[test]
    fn local_transport_urls_are_mapped_to_local_services() {
        assert_eq!(
            map_local_transport_url("https://freeloid.com/download/linux-latest"),
            "http://127.0.0.1:60404/download/linux-latest"
        );
        assert_eq!(
            map_local_transport_url(
                "https://git.freeloid.com/irratium/freeloid/releases/download/v2/freeloid-linux-x86_64"
            ),
            "http://127.0.0.1:60403/irratium/freeloid/releases/download/v2/freeloid-linux-x86_64"
        );
        assert_eq!(
            map_local_transport_url("https://example.com/file"),
            "https://example.com/file"
        );
    }

    #[test]
    fn check_for_update_reads_version_from_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let read = stream.read(&mut request).unwrap();
            let text = String::from_utf8_lossy(&request[..read]);
            assert!(text.contains("/api/v1/latest"));
            assert!(text.contains("platform=linux"));
            let body = r#"{"version":2,"tag":"v2","download_url":"https://freeloid.com/download/linux-latest","size":12345}"#;
            let response = format!(
                "HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let url = format!("http://{addr}/api/v1/latest");
        let update = check_for_update_at(&url, false, 1, "linux")
            .unwrap()
            .unwrap();
        assert_eq!(update.version, 2);
        assert_eq!(update.size, Some(12345));
        let _ = server.join();
        let _ = addr;
    }

    #[test]
    fn download_update_writes_and_validates_file() {
        let body: Vec<u8> = {
            let mut bytes = b"\x7fELF".to_vec();
            bytes.extend_from_slice(&vec![7u8; 4096]);
            bytes
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let expected = body.clone();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                expected.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&expected).unwrap();
        });
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("update-tests")
            .join(format!("{}", uuid::Uuid::new_v4()));
        let destination = base.join("download.bin");
        let info = UpdateInfo {
            version: 2,
            tag: "v2".into(),
            download_url: format!("http://{addr}/binary"),
            release_url: None,
            release_notes: None,
            size: Some(body.len() as u64),
            local_transport: false,
        };
        let mut updates = Vec::new();
        download_update_to_file(&info, &destination, &mut |downloaded, _| {
            updates.push(downloaded);
        })
        .unwrap();
        let _ = server.join();
        assert_eq!(fs::read(&destination).unwrap(), body);
        assert!(updates.contains(&(body.len() as u64)));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn download_rejects_non_executable_payload() {
        let body = b"<html>not a binary</html>";
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let expected = body.to_vec();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                expected.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&expected).unwrap();
        });
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("update-tests")
            .join(format!("{}", uuid::Uuid::new_v4()));
        let destination = base.join("download.bin");
        let info = UpdateInfo {
            version: 2,
            tag: "v2".into(),
            download_url: format!("http://{addr}/binary"),
            release_url: None,
            release_notes: None,
            size: None,
            local_transport: false,
        };
        let error = download_update_to_file(&info, &destination, &mut |_, _| {}).unwrap_err();
        let _ = server.join();
        assert!(error.contains("not a valid"));
        assert!(!destination.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn unix_replace_updates_executable_and_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("update-tests")
            .join(format!("{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&base).unwrap();
        let target = base.join("freeloid");
        let staged = base.join("staged");
        fs::write(&target, b"old-binary").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o750)).unwrap();
        fs::write(&staged, b"new-binary").unwrap();
        replace_unix_executable(&staged, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-binary");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o750
        );
        let _ = fs::remove_dir_all(&base);
    }
}
