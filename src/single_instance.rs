#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
#[cfg(target_os = "windows")]
use windows::Win32::System::Threading::CreateMutexW;
#[cfg(target_os = "windows")]
use windows_core::w;

pub struct InstanceGuard {
    #[cfg(target_os = "windows")]
    handle: HANDLE,
}

impl InstanceGuard {
    pub fn acquire() -> Option<Self> {
        #[cfg(target_os = "windows")]
        {
            let handle = unsafe { CreateMutexW(None, false, w!("Local\\ytm-lite")) }.ok()?;
            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS {
                let _ = unsafe { CloseHandle(handle) };
                return None;
            }
            Some(Self { handle })
        }

        #[cfg(not(target_os = "windows"))]
        {
            Some(Self {})
        }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}
