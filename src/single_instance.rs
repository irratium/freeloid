use std::path::{Path, PathBuf};

pub(crate) struct SingleInstance {
    inner: platform::Instance,
}

pub(crate) struct ActivationMessage {
    pub(crate) path: Option<PathBuf>,
    pub(crate) activation_token: Option<String>,
}

impl SingleInstance {
    pub(crate) fn drain_messages(&mut self) -> Vec<ActivationMessage> {
        self.inner.drain_messages()
    }
}

pub(crate) fn launch_activation_token() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|token| !token.is_empty()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub(crate) fn send_to_existing_instance(
    path: Option<&Path>,
    activation_token: Option<&str>,
) -> bool {
    platform::send_to_existing_instance(path, activation_token)
}

pub(crate) fn try_create_single_instance() -> Option<SingleInstance> {
    platform::Instance::create().map(|inner| SingleInstance { inner })
}

pub(crate) fn set_pending_activation_token(token: Option<String>) {
    #[cfg(target_os = "linux")]
    winit::platform::wayland::set_focus_activation_token(token);
    #[cfg(not(target_os = "linux"))]
    let _ = token;
}

pub(crate) fn activate_window() {
    platform::activate_window();
}

const MAX_MESSAGE_SIZE: usize = 64 * 1024;

fn encode_message(path: Option<&Path>, activation_token: Option<&str>) -> Vec<u8> {
    let token = activation_token.unwrap_or_default().as_bytes();
    let token_len = token.len().min(MAX_MESSAGE_SIZE - 4);
    let mut bytes = Vec::with_capacity(4 + token_len + 256);
    bytes.extend_from_slice(&(token_len as u32).to_le_bytes());
    bytes.extend_from_slice(&token[..token_len]);
    if let Some(path) = path {
        let path = path.to_string_lossy();
        let remaining = MAX_MESSAGE_SIZE - bytes.len();
        let path = &path.as_bytes()[..path.len().min(remaining)];
        bytes.extend_from_slice(path);
    }
    bytes
}

fn decode_message(bytes: &[u8]) -> Option<ActivationMessage> {
    if bytes.len() < 4 {
        return None;
    }
    let token_len = u32::from_le_bytes(bytes[..4].try_into().ok()?) as usize;
    let token_end = 4usize.checked_add(token_len)?;
    if token_end > bytes.len() {
        return None;
    }
    let activation_token = String::from_utf8(bytes[4..token_end].to_vec())
        .ok()
        .filter(|token| !token.is_empty());
    let path = String::from_utf8_lossy(&bytes[token_end..]);
    let path = (!path.is_empty()).then(|| PathBuf::from(path.into_owned()));
    Some(ActivationMessage {
        path,
        activation_token,
    })
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        net::Shutdown,
        os::unix::net::{UnixListener, UnixStream},
        time::Duration,
    };

    pub(crate) struct Instance {
        listener: UnixListener,
        path: PathBuf,
    }

    fn socket_path() -> PathBuf {
        #[cfg(target_os = "linux")]
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty())
        {
            return PathBuf::from(runtime).join("freeloid.sock");
        }
        #[cfg(target_os = "macos")]
        if let Some(runtime) = std::env::var_os("TMPDIR").filter(|value| !value.is_empty()) {
            return PathBuf::from(runtime).join("freeloid.sock");
        }
        crate::app_assets::freeloid_data_dir().join("freeloid.sock")
    }

    impl Instance {
        pub(crate) fn create() -> Option<Self> {
            let path = socket_path();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).ok()?;
            }
            for _ in 0..2 {
                match UnixListener::bind(&path) {
                    Ok(listener) => {
                        if listener.set_nonblocking(true).is_err() {
                            let _ = fs::remove_file(&path);
                            return None;
                        }
                        return Some(Self { listener, path });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                        if UnixStream::connect(&path).is_ok() {
                            return None;
                        }
                        let _ = fs::remove_file(&path);
                    }
                    Err(_) => return None,
                }
            }
            None
        }

        pub(crate) fn drain_messages(&mut self) -> Vec<ActivationMessage> {
            let mut messages = Vec::new();
            loop {
                match self.listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                        let mut bytes = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(read) => {
                                    bytes.extend_from_slice(&chunk[..read]);
                                    if bytes.len() >= MAX_MESSAGE_SIZE {
                                        break;
                                    }
                                }
                                Err(error)
                                    if matches!(
                                        error.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    break;
                                }
                                Err(_) => break,
                            }
                        }
                        let message = decode_message(&bytes);
                        if let Some(message) = message {
                            messages.push(message);
                        }
                        if messages.len() >= 64 {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
            messages
        }
    }

    impl Drop for Instance {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub(crate) fn send_to_existing_instance(
        path: Option<&Path>,
        activation_token: Option<&str>,
    ) -> bool {
        let Ok(mut stream) = UnixStream::connect(socket_path()) else {
            return false;
        };
        let bytes = encode_message(path, activation_token);
        if stream.write_all(&bytes).is_err() {
            return false;
        }
        let _ = stream.shutdown(Shutdown::Write);
        true
    }

    pub(crate) fn activate_window() {}
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use core::ffi::c_void;
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr::null_mut, time::Duration};

    type Handle = *mut c_void;
    type Hwnd = *mut c_void;
    type Lparam = isize;

    const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PIPE_BUSY: u32 = 231;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_PIPE_LISTENING: u32 = 536;
    const ERROR_NO_DATA: u32 = 232;
    const ERROR_BROKEN_PIPE: u32 = 109;
    const ERROR_MORE_DATA: u32 = 234;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0;
    const PIPE_READMODE_BYTE: u32 = 0;
    const PIPE_NOWAIT: u32 = 1;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    const GW_OWNER: u32 = 4;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(
            mutex_attributes: *mut c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> Handle;
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buffer_size: u32,
            in_buffer_size: u32,
            default_timeout: u32,
            security_attributes: *mut c_void,
        ) -> Handle;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *mut c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: Handle,
        ) -> Handle;
        fn ConnectNamedPipe(pipe: Handle, overlapped: *mut c_void) -> i32;
        fn DisconnectNamedPipe(pipe: Handle) -> i32;
        fn ReadFile(
            file: Handle,
            buffer: *mut c_void,
            bytes_to_read: u32,
            bytes_read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            file: Handle,
            buffer: *const c_void,
            bytes_to_write: u32,
            bytes_written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(object: Handle) -> i32;
        fn GetLastError() -> u32;
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentThreadId() -> u32;
        fn ProcessIdToSessionId(process_id: u32, session_id: *mut u32) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            callback: unsafe extern "system" fn(Hwnd, Lparam) -> i32,
            lparam: Lparam,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn GetWindow(hwnd: Hwnd, command: u32) -> Hwnd;
        fn ShowWindow(hwnd: Hwnd, command: i32) -> i32;
        fn GetForegroundWindow() -> Hwnd;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn BringWindowToTop(hwnd: Hwnd) -> i32;
        fn SetActiveWindow(hwnd: Hwnd) -> Hwnd;
        fn SetFocus(hwnd: Hwnd) -> Hwnd;
        fn AttachThreadInput(attach: u32, attach_to: u32, do_attach: i32) -> i32;
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain(Some(0)).collect()
    }

    fn session_id() -> u32 {
        let mut session_id = 0;
        let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) };
        if ok == 0 { 0 } else { session_id }
    }

    fn pipe_name() -> Vec<u16> {
        wide(&format!(
            r"\\.\pipe\FreeloidSingleInstance_v1_{}",
            session_id()
        ))
    }

    pub(crate) struct Instance {
        mutex: Handle,
        pipe: Handle,
        connected: bool,
    }

    impl Instance {
        pub(crate) fn create() -> Option<Self> {
            let mutex_name = wide(r"Local\FreeloidSingleInstanceMutex_v1");
            let mutex = unsafe { CreateMutexW(null_mut(), 0, mutex_name.as_ptr()) };
            if mutex.is_null() {
                return None;
            }
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    CloseHandle(mutex);
                }
                return None;
            }

            let name = pipe_name();
            let pipe = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    MAX_MESSAGE_SIZE as u32,
                    0,
                    null_mut(),
                )
            };
            if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
                unsafe {
                    CloseHandle(mutex);
                }
                return None;
            }
            Some(Self {
                mutex,
                pipe,
                connected: false,
            })
        }

        pub(crate) fn drain_messages(&mut self) -> Vec<ActivationMessage> {
            let mut messages = Vec::new();
            loop {
                if !self.connected {
                    let connected = unsafe { ConnectNamedPipe(self.pipe, null_mut()) };
                    if connected == 0 {
                        let error = unsafe { GetLastError() };
                        if error != ERROR_PIPE_CONNECTED {
                            if error == ERROR_PIPE_LISTENING {
                                break;
                            }
                            break;
                        }
                    }
                    self.connected = true;
                }

                let mut bytes = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut disconnected = false;
                loop {
                    let mut read = 0u32;
                    let ok = unsafe {
                        ReadFile(
                            self.pipe,
                            chunk.as_mut_ptr().cast::<c_void>(),
                            chunk.len() as u32,
                            &mut read,
                            null_mut(),
                        )
                    };
                    if ok != 0 {
                        bytes.extend_from_slice(&chunk[..read as usize]);
                        if bytes.len() >= MAX_MESSAGE_SIZE {
                            break;
                        }
                        continue;
                    }
                    match unsafe { GetLastError() } {
                        ERROR_NO_DATA => break,
                        ERROR_BROKEN_PIPE => {
                            disconnected = true;
                            break;
                        }
                        ERROR_MORE_DATA => {
                            bytes.extend_from_slice(&chunk[..read as usize]);
                            if bytes.len() >= MAX_MESSAGE_SIZE {
                                disconnected = true;
                                break;
                            }
                        }
                        _ => {
                            disconnected = true;
                            break;
                        }
                    }
                }

                if !disconnected {
                    break;
                }
                if let Some(message) = decode_message(&bytes) {
                    messages.push(message);
                }
                unsafe {
                    DisconnectNamedPipe(self.pipe);
                }
                self.connected = false;
                if messages.len() >= 64 {
                    break;
                }
            }
            messages
        }
    }

    impl Drop for Instance {
        fn drop(&mut self) {
            unsafe {
                if self.connected {
                    DisconnectNamedPipe(self.pipe);
                }
                if self.pipe != INVALID_HANDLE_VALUE && !self.pipe.is_null() {
                    CloseHandle(self.pipe);
                }
                if !self.mutex.is_null() {
                    CloseHandle(self.mutex);
                }
            }
        }
    }

    pub(crate) fn send_to_existing_instance(
        path: Option<&Path>,
        activation_token: Option<&str>,
    ) -> bool {
        let name = pipe_name();
        for attempt in 0..20 {
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_WRITE,
                    0,
                    null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                let bytes = encode_message(path, activation_token);
                let mut written = 0u32;
                let _ = unsafe {
                    WriteFile(
                        handle,
                        bytes.as_ptr().cast::<c_void>(),
                        bytes.len() as u32,
                        &mut written,
                        null_mut(),
                    )
                };
                unsafe {
                    CloseHandle(handle);
                }
                return true;
            }
            let error = unsafe { GetLastError() };
            if matches!(error, ERROR_PIPE_BUSY | ERROR_FILE_NOT_FOUND) && attempt + 1 < 20 {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            return false;
        }
        false
    }

    struct WindowSearch {
        process_id: u32,
        hwnd: Hwnd,
    }

    unsafe extern "system" fn find_main_window(hwnd: Hwnd, lparam: Lparam) -> i32 {
        let search = unsafe { &mut *(lparam as *mut WindowSearch) };
        let mut window_process_id = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut window_process_id);
        }
        if window_process_id == search.process_id
            && unsafe { IsWindowVisible(hwnd) } != 0
            && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
        {
            search.hwnd = hwnd;
            return 0;
        }
        1
    }

    pub(crate) fn activate_window() {
        let mut search = WindowSearch {
            process_id: unsafe { GetCurrentProcessId() },
            hwnd: null_mut(),
        };
        unsafe {
            EnumWindows(find_main_window, &mut search as *mut WindowSearch as isize);
        }
        let hwnd = search.hwnd;
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }

            let foreground = GetForegroundWindow();
            let foreground_thread = if foreground.is_null() {
                0
            } else {
                GetWindowThreadProcessId(foreground, null_mut())
            };
            let current_thread = GetCurrentThreadId();
            let attached = foreground_thread != 0
                && foreground_thread != current_thread
                && AttachThreadInput(current_thread, foreground_thread, 1) != 0;
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            SetActiveWindow(hwnd);
            SetFocus(hwnd);
            if attached {
                AttachThreadInput(current_thread, foreground_thread, 0);
            }
        }
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
mod platform {
    use super::*;

    pub(crate) struct Instance;

    impl Instance {
        pub(crate) fn create() -> Option<Self> {
            None
        }

        pub(crate) fn drain_messages(&mut self) -> Vec<ActivationMessage> {
            Vec::new()
        }
    }

    pub(crate) fn send_to_existing_instance(
        _path: Option<&Path>,
        _activation_token: Option<&str>,
    ) -> bool {
        false
    }

    pub(crate) fn activate_window() {}
}
