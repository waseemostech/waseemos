//! Process-tree termination guards for `exec` and `process` (`W-P1-22`).
//!
//! - **Windows:** the spawned shell is assigned to a Win32 Job Object with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Closing the job handle (on timeout,
//!   `stop`, or RAII `Drop`) terminates the shell and every descendant still in
//!   the job. If job creation or assignment fails, attachment returns an error
//!   and the caller fails honestly instead of claiming tree termination.
//! - **Unix:** `shell_command` spawns the shell in its own process group
//!   (`process_group(0)`); the guard sends `SIGKILL` to the whole group via
//!   `killpg` on timeout, `stop`, or `Drop`.
//!
//! Honest limitations: a descendant that calls `setsid`/double-forks to
//! daemonize escapes a Unix process group, and Windows job assignment can fail
//! under restrictive nested-job policies (surfaced as an explicit error).

#[cfg(windows)]
struct SendHandle(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a Win32 kernel handle is a process-global reference that can be
// closed from any thread; this struct owns the handle exclusively and never
// shares it without synchronization.
#[cfg(windows)]
unsafe impl Send for SendHandle {}

#[cfg(windows)]
pub struct ProcessTreeGuard {
    job: Option<SendHandle>,
}

#[cfg(unix)]
pub struct ProcessTreeGuard {
    pgid: Option<i32>,
}

#[cfg(windows)]
impl ProcessTreeGuard {
    /// Attach the live child process to a kill-on-close Job Object.
    pub fn attach(child: &tokio::process::Child) -> Result<Self, String> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
            System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
        };

        // SAFETY: CreateJobObjectW with null name and null security attributes
        // creates an unnamed job object owned by this process.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() || job == INVALID_HANDLE_VALUE {
            return Err("CreateJobObjectW failed".into());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is an initialized structure of the exact size declared
        // for JobObjectExtendedLimitInformation.
        let ok = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            // SAFETY: `job` is a valid handle created above.
            unsafe { CloseHandle(job) };
            return Err("SetInformationJobObject failed".into());
        }
        let process_handle = child
            .raw_handle()
            .ok_or_else(|| "spawned shell has no process handle".to_string())?;
        // SAFETY: `process_handle` is a valid process handle for the live
        // spawned shell; assignment must happen right after spawn.
        let ok = unsafe { AssignProcessToJobObject(job, process_handle as HANDLE) };
        if ok == 0 {
            // SAFETY: `job` is a valid handle created above.
            unsafe { CloseHandle(job) };
            return Err(
                "AssignProcessToJobObject failed: process tree cleanup cannot be guaranteed".into(),
            );
        }
        Ok(Self {
            job: Some(SendHandle(job)),
        })
    }

    /// Close the job handle, terminating all processes still in the job.
    pub fn kill_all(&mut self) {
        if let Some(SendHandle(job)) = self.job.take() {
            // SAFETY: closing the last job handle with KILL_ON_JOB_CLOSE
            // terminates every process associated with the job.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(job) };
        }
    }

    /// Whether the job handle is still open (tree termination active).
    pub fn is_active(&self) -> bool {
        self.job.is_some()
    }
}

#[cfg(unix)]
impl ProcessTreeGuard {
    /// Bind to the process group created by `shell_command` (`process_group(0)`).
    pub fn attach(child: &tokio::process::Child) -> Result<Self, String> {
        let pid = child
            .id()
            .ok_or_else(|| "spawned shell has no PID".to_string())?;
        Ok(Self {
            pgid: Some(pid as i32),
        })
    }

    /// Send `SIGKILL` to the whole process group.
    pub fn kill_all(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            // SAFETY: `killpg` with a valid positive PGID and SIGKILL only
            // signals processes in that group; ESRCH is harmless.
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
        }
    }

    /// Whether group termination is still armed.
    pub fn is_active(&self) -> bool {
        self.pgid.is_some()
    }
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        self.kill_all();
    }
}
