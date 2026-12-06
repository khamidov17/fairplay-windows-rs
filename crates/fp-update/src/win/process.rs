use crate::apply::{AppProcess, Launcher, ParentWaiter};
use fp_windows::runtime::ProcessWatch;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
};

pub struct WinLauncher;

pub struct Spawned(Child);

impl AppProcess for Spawned {
    fn has_exited(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }

    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Launcher for WinLauncher {
    fn start_app(&self, exe: &Path, args: &[&str]) -> io::Result<Box<dyn AppProcess>> {
        let mut command = Command::new(exe);
        command.args(args).creation_flags(CREATE_NEW_PROCESS_GROUP);
        if let Some(dir) = exe.parent() {
            command.current_dir(dir);
        }
        Ok(Box::new(Spawned(command.spawn()?)))
    }

    fn spawn_helper(&self, exe: &Path, args: &[String]) -> io::Result<()> {
        let mut command = Command::new(exe);
        command
            .args(args)
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        if let Some(dir) = exe.parent() {
            command.current_dir(dir);
        }
        command.spawn().map(drop)
    }
}

pub struct WinWaiter;

impl ParentWaiter for WinWaiter {
    fn wait_exit(&self, pid: u32, timeout: Duration) -> bool {
        match ProcessWatch::open(pid) {
            Ok(watch) => watch.wait_for_exit(timeout).unwrap_or(false),
            // not found / invalid pid: it is already gone
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd() -> std::path::PathBuf {
        std::path::PathBuf::from(
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into()),
        )
    }

    #[test]
    fn waiter_sees_a_child_exit_and_a_missing_pid() {
        let child = Command::new(cmd()).args(["/C", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        assert!(WinWaiter.wait_exit(pid, Duration::from_secs(10)));
        drop(child);
        assert!(WinWaiter.wait_exit(0, Duration::from_millis(10)));
    }

    #[test]
    fn waiter_times_out_on_a_live_process() {
        let mut child = Command::new(cmd())
            .args(["/C", "ping -n 20 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        assert!(!WinWaiter.wait_exit(child.id(), Duration::from_millis(200)));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn launcher_reports_exit_and_kill() {
        let mut p = WinLauncher.start_app(&cmd(), &["/C", "exit 3"]).unwrap();
        for _ in 0..100 {
            if p.has_exited() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(p.has_exited());
        let mut live = WinLauncher
            .start_app(&cmd(), &["/C", "ping -n 30 127.0.0.1 >nul"])
            .unwrap();
        assert!(!live.has_exited());
        live.kill();
        assert!(live.has_exited());
    }
}
