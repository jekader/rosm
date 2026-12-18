//! Restarting the shell: the command to run and the order of the steps.
//!
//! File → Restart has to hand the current session to a new process without
//! losing an edit and without the child meeting a resource the parent still
//! holds. The planning is plain data here so it can be tested without starting
//! a process: [`RestartCommand`] is the executable plus the original argument
//! vector, and [`restart_steps`]/[`relaunch_with`] fix the order
//! (save the session, release the lock, spawn, exit).
//!
//! This shell has no global single-instance lock file, but it can hold
//! cross-process resources: the session file is written under a file lock, and
//! the remote-control listener owns a TCP port. Both are released before the
//! spawn; [`RestartStep::ReleaseLock`] is the one place a future instance lock
//! must be dropped too.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The environment variable that tells the restarted child to restore a
/// session regardless of the normal restore policy or a file argument.
pub const RESTORE_SESSION_ENV: &str = "ROSM_RESTORE_SESSION";

/// What to run to restart: the current executable and the original arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartCommand {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
}

impl RestartCommand {
    /// Assembles a command from an executable and an argument vector, without
    /// the program name (the `argv[0]` the OS supplies).
    pub fn new(exe: impl Into<PathBuf>, args: impl IntoIterator<Item = OsString>) -> Self {
        Self {
            exe: exe.into(),
            args: args.into_iter().collect(),
        }
    }

    /// The running process: `current_exe()` and every argument after argv[0].
    pub fn current() -> std::io::Result<Self> {
        Ok(Self::new(
            std::env::current_exe()?,
            std::env::args_os().skip(1),
        ))
    }

    pub fn program(&self) -> &Path {
        &self.exe
    }

    /// The command line as one line, for the status bar and tests.
    #[cfg(test)]
    pub fn display(&self) -> String {
        let mut out = self.exe.display().to_string();
        for arg in &self.args {
            out.push(' ');
            out.push_str(&arg.to_string_lossy());
        }
        out
    }
}

/// One step of a restart, in the order it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartStep {
    /// Write the session (and snapshot unsaved layers) before anything exits.
    SaveSession,
    /// Drop the single-instance lock / cross-process resources.
    ReleaseLock,
    /// Start the new process.
    Spawn,
    /// Close the current window; `on_exit` finishes the session.
    Exit,
}

/// The ordered steps of a restart. The lock step is only present when a lock
/// is held, and it always comes before the spawn: the child must never see a
/// second instance behind it.
pub fn restart_steps(lock_held: bool) -> Vec<RestartStep> {
    let mut steps = vec![RestartStep::SaveSession];
    if lock_held {
        steps.push(RestartStep::ReleaseLock);
    }
    steps.push(RestartStep::Spawn);
    steps.push(RestartStep::Exit);
    steps
}

/// Runs the restart steps with injected actions, so a test can observe their
/// order without writing a session file or starting a process.
pub fn relaunch_with(
    lock_held: bool,
    mut save_session: impl FnMut() -> Result<(), String>,
    mut release_lock: impl FnMut(),
    mut spawn: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    for step in restart_steps(lock_held) {
        match step {
            RestartStep::SaveSession => save_session()?,
            RestartStep::ReleaseLock => release_lock(),
            RestartStep::Spawn => spawn()?,
            RestartStep::Exit => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_restart_command_keeps_the_exe_and_every_argument() {
        let command = RestartCommand::new(
            "/opt/rosm/bin/rosm-gui",
            ["--style", "Minimal", "map.osm"].map(OsString::from),
        );
        assert_eq!(command.program(), Path::new("/opt/rosm/bin/rosm-gui"));
        assert_eq!(
            command.args,
            ["--style", "Minimal", "map.osm"].map(OsString::from)
        );
        assert_eq!(
            command.display(),
            "/opt/rosm/bin/rosm-gui --style Minimal map.osm"
        );
    }

    #[test]
    fn the_current_command_is_this_executable_and_argument_vector() {
        let command = RestartCommand::current().expect("the test binary has a path");
        assert_eq!(command.exe, std::env::current_exe().unwrap());
        assert_eq!(
            command.args,
            std::env::args_os().skip(1).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_lock_is_released_before_the_new_process_spawns() {
        let order = std::cell::RefCell::new(Vec::new());
        relaunch_with(
            true,
            || {
                order.borrow_mut().push("save");
                Ok(())
            },
            || order.borrow_mut().push("release"),
            || {
                order.borrow_mut().push("spawn");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(order.into_inner(), ["save", "release", "spawn"]);
        assert_eq!(
            restart_steps(true),
            [
                RestartStep::SaveSession,
                RestartStep::ReleaseLock,
                RestartStep::Spawn,
                RestartStep::Exit
            ]
        );
        // Without a lock there is nothing to release, but the spawn still
        // follows the saved session.
        assert_eq!(
            restart_steps(false),
            [
                RestartStep::SaveSession,
                RestartStep::Spawn,
                RestartStep::Exit
            ]
        );
    }

    #[test]
    fn a_failed_session_write_never_spawns() {
        let mut spawned = false;
        let error = relaunch_with(
            true,
            || Err("disk full".to_owned()),
            || panic!("the lock must not be released after a failed save"),
            || {
                spawned = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(error, "disk full");
        assert!(!spawned);
    }
}
