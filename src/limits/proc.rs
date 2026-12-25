//! Running a provider's command-line tool: found on PATH only, started without a console in
//! an empty folder of SuiDock's own, held to a time limit, and closed along with every
//! process it started.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, THREAD_SUSPEND_RESUME,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// How long a tool gets to leave by itself before it is killed, so one that is saving a
/// refreshed sign-in can finish.
const GRACE: Duration = Duration::from_secs(2);
/// Inherited variables that would point a tool at another account, endpoint or mode than the
/// subscription it is signed in to.
const SCRUBBED: [&str; 12] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "GEMINI_API_KEY",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
];
/// The most output read from a tool.
const MAX_OUTPUT: u64 = 256 * 1024;

/// The first of `names` (file names with extensions, best first) in a folder on PATH or in
/// `extra`. Relative PATH entries are skipped, so the current folder is never searched.
pub fn find(names: &[&str], extra: &[PathBuf]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).chain(extra.iter().cloned()).collect();
    find_in(names, &dirs)
}

fn find_in(names: &[&str], dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .filter(|d| d.is_absolute())
        .find_map(|d| names.iter().map(|n| d.join(n)).find(|p| p.is_file()))
}

struct Job(HANDLE);

impl Job {
    /// A job that kills its processes when dropped.
    fn holding(child: &Child) -> windows::core::Result<Job> {
        unsafe {
            let job = Job(CreateJobObjectW(None, None)?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            )?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }

    /// Kills the processes whose program file is one of `names`, then lets the rest outlive
    /// the job.
    fn release(&self, names: &[&str]) {
        // `JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for more ids than a tool starts.
        #[repr(C)]
        struct Ids {
            assigned: u32,
            listed: u32,
            // A browser with many tabs is many processes.
            ids: [usize; 2048],
        }
        let mut list = Ids { assigned: 0, listed: 0, ids: [0; 2048] };
        unsafe {
            let size = std::mem::size_of::<Ids>() as u32;
            // With more processes than room it fails but still lists what fits.
            let _ = QueryInformationJobObject(Some(self.0), JobObjectBasicProcessIdList, &mut list as *mut _ as *mut _, size, None);
            if list.listed == 0 {
                return;
            }
            for &pid in list.ids.iter().take(list.listed as usize) {
                let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, false, pid as u32) else { continue };
                let mut path = [0u16; 1024];
                let mut len = path.len() as u32;
                if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len).is_ok() {
                    let path = String::from_utf16_lossy(&path[..len as usize]);
                    let file = path.rsplit('\\').next().unwrap_or_default();
                    if names.iter().any(|n| n.eq_ignore_ascii_case(file)) {
                        let _ = TerminateProcess(process, 1);
                    }
                }
                let _ = CloseHandle(process);
            }
            let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            let _ = SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            );
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Starts the threads of a process created suspended; false when none could be.
fn resume(pid: u32) -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return false };
        let mut entry = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut resumed = false;
        let mut more = Thread32First(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32OwnerProcessID == pid {
                if let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                    resumed |= ResumeThread(thread) != u32::MAX;
                    let _ = CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        resumed
    }
}

/// A running tool, read line by line.
pub struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    deadline: Instant,
    _job: Job,
}

impl Session {
    /// Starts `exe` with fixed arguments. Errors carry no detail that could name the user.
    pub fn start(exe: &Path, args: &[&str], limit: Duration) -> Result<Session, String> {
        let dir = crate::config::data_dir().join("limits-cwd");
        std::fs::create_dir_all(&dir).map_err(|_| "Couldn't prepare a working folder".to_string())?;
        let mut command = Command::new(exe);
        for name in SCRUBBED {
            command.env_remove(name);
        }
        // An npm shim's bare `node` must not be looked up in the working folder.
        command.env("NoDefaultCurrentDirectoryInExePath", "1");
        // An update Antigravity CLI began would be cut off when the job closes.
        command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        let mut child = command
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Suspended until it is in the job, so nothing it starts can slip out.
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()
            .map_err(|_| "Couldn't start the tool".to_string())?;
        let job = match Job::holding(&child) {
            Ok(job) if resume(child.id()) => job,
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Couldn't supervise the tool".into());
            }
        };
        let stdout = child.stdout.take().ok_or("Couldn't read from the tool")?;
        let (tx, lines) = sync_channel(256);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout.take(MAX_OUTPUT));
            let mut buf = Vec::new();
            while matches!(reader.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
                let line = String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string();
                buf.clear();
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Ok(Session { child, stdin, lines, deadline: Instant::now() + limit, _job: job })
    }

    pub fn send(&mut self, line: &str) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("The tool is not listening")?;
        writeln!(stdin, "{line}").and_then(|()| stdin.flush()).map_err(|_| "The tool stopped early".to_string())
    }

    /// Signals the end of input.
    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    /// The next line of output, waiting at most `wait`; for tools that are answered while
    /// they run.
    pub fn line_within(&mut self, wait: Duration) -> Option<String> {
        self.lines.recv_timeout(wait).ok()
    }

    /// The tool is past its time limit.
    pub fn overdue(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Whether the tool has ended by itself, and if so whether it succeeded.
    pub fn exited(&mut self) -> Option<bool> {
        self.child.try_wait().ok().flatten().map(|s| s.success())
    }

    /// Ends the tool, but leaves running what it opened for the user: a browser it had to start
    /// is in the job too, and would close with it. Should this fail, everything closes.
    pub fn end_keeping_opened(mut self, tool: &Path) {
        // Time to finish saving a sign-in, as when it is dropped.
        self.close_input();
        let until = Instant::now() + GRACE;
        while self.exited().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(25));
        }
        let own = tool.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        self._job.release(&[own, "node.exe", "cmd.exe", "rundll32.exe"]);
    }

    /// The next line of output; None at the end of output.
    pub fn line(&mut self) -> Result<Option<String>, String> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        match self.lines.recv_timeout(left) {
            Ok(line) => Ok(Some(line)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err("The tool took too long".into()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stdin = None;
        let until = Instant::now() + GRACE;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs `exe` to the end of its output and returns it.
pub fn run(exe: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    let mut session = Session::start(exe, args, limit)?;
    session.close_input();
    let mut out = String::new();
    while let Some(line) = session.line()? {
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_runs_in_its_job_and_its_output_is_read() {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("cmd.exe");
        let out = run(&cmd, &["/d", "/c", "echo hello"], Duration::from_secs(20)).unwrap();
        assert_eq!(out.trim(), "hello");
        let slow = run(&cmd, &["/d", "/c", "ping -n 30 127.0.0.1"], Duration::from_millis(300));
        assert!(slow.is_err());
    }

    #[test]
    fn what_a_tool_opened_outlives_it() {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("cmd.exe");
        let out = std::env::temp_dir().join(format!("suidock-opened-{}.txt", std::process::id()));
        // ping.exe stands in for a browser; cmd.exe is the tool that opened it.
        let opener = format!("start /b ping -n 3 127.0.0.1 >\"{}\" 2>&1", out.display());
        let script = out.with_extension("cmd");
        std::fs::write(&script, format!("@echo off\r\n{opener}\r\n")).unwrap();
        let mut session = Session::start(&cmd, &["/d", "/c", script.to_str().unwrap()], Duration::from_secs(20)).unwrap();
        while session.exited().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        session.end_keeping_opened(&cmd);
        std::thread::sleep(Duration::from_secs(4));
        let replies = std::fs::read_to_string(&out).unwrap_or_default().matches("TTL=").count();
        let _ = (std::fs::remove_file(&out), std::fs::remove_file(&script));
        assert_eq!(replies, 3);
    }

    #[test]
    fn only_absolute_folders_are_searched() {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        assert_eq!(find_in(&["cmd.exe"], &[PathBuf::from("."), system.clone()]), Some(system.join("cmd.exe")));
        assert_eq!(find_in(&["Cargo.toml"], &[PathBuf::from(".")]), None);
    }
}
