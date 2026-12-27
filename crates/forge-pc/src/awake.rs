#[derive(Default)]
pub struct Awake {
    #[cfg(windows)]
    request: Option<windows::Win32::Foundation::HANDLE>,
    #[cfg(target_os = "macos")]
    helper: Option<std::process::Child>,
    #[cfg(not(any(windows, target_os = "macos")))]
    helper: Option<std::process::Child>,
}

impl Awake {
    pub fn set(&mut self, on: bool) -> Result<(), String> {
        if on == self.is_on() {
            return Ok(());
        }
        if on { self.hold() } else { self.release() }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod system {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Power::{
        PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
    };
    use windows::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    use windows::core::PWSTR;

    use super::Awake;

    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
    const REASON: &str = "Forge: an agent is working\0";

    // SAFETY: a power request handle belongs to the process and works from every thread.
    unsafe impl Send for Awake {}

    fn close(handle: HANDLE) -> Result<(), String> {
        // SAFETY: `handle` came from PowerCreateRequest and is closed once.
        unsafe { CloseHandle(handle) }.map_err(|err| err.to_string())
    }

    impl Awake {
        pub fn is_on(&self) -> bool {
            self.request.is_some()
        }

        pub(super) fn hold(&mut self) -> Result<(), String> {
            let mut words: Vec<u16> = REASON.encode_utf16().collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: PWSTR(words.as_mut_ptr()),
                },
            };
            // SAFETY: `context` and the text it points to outlive the call, which copies them.
            let handle = unsafe { PowerCreateRequest(&context) }.map_err(|err| err.to_string())?;
            // SAFETY: `handle` is the live request made above.
            if let Err(err) = unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) } {
                close(handle)?;
                return Err(err.to_string());
            }
            self.request = Some(handle);
            Ok(())
        }

        pub(super) fn release(&mut self) -> Result<(), String> {
            let Some(handle) = self.request.take() else {
                return Ok(());
            };
            // SAFETY: `handle` is the live request this value holds.
            let cleared = unsafe { PowerClearRequest(handle, PowerRequestSystemRequired) };
            close(handle)?;
            cleared.map_err(|err| err.to_string())
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::process::{Command, Stdio};

    use super::Awake;

    impl Awake {
        pub fn is_on(&self) -> bool {
            self.helper.is_some()
        }

        pub(super) fn hold(&mut self) -> Result<(), String> {
            let helper = Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &std::process::id().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| err.to_string())?;
            self.helper = Some(helper);
            Ok(())
        }

        pub(super) fn release(&mut self) -> Result<(), String> {
            let Some(mut helper) = self.helper.take() else {
                return Ok(());
            };
            helper
                .kill()
                .and_then(|()| helper.wait())
                .map(|_| ())
                .map_err(|err| err.to_string())
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use std::process::{Command, Stdio};

    use super::Awake;

    impl Awake {
        pub fn is_on(&self) -> bool {
            self.helper.is_some()
        }

        /// The lock lasts as long as `cat` does, and `cat` ends when its input closes, which
        /// also happens when this process dies.
        pub(super) fn hold(&mut self) -> Result<(), String> {
            let helper = Command::new("systemd-inhibit")
                .args([
                    "--what=idle:sleep",
                    "--who=Forge",
                    "--why=An agent is working",
                    "cat",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| format!("keep the computer awake with systemd-inhibit: {err}"))?;
            self.helper = Some(helper);
            Ok(())
        }

        pub(super) fn release(&mut self) -> Result<(), String> {
            let Some(mut helper) = self.helper.take() else {
                return Ok(());
            };
            drop(helper.stdin.take());
            helper.wait().map(|_| ()).map_err(|err| err.to_string())
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}
