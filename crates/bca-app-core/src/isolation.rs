//! The app's side of Isolated mode (`bca::sandbox`, docs/ISOLATION.md): Docker's state and the agent image for the
//! Setup Checklist, building the image with progress, the project default, and signing an agent in inside a
//! container. Everything here blocks (it asks Docker): call it off the UI thread.

use crate::config::Config;
use crate::tasks::{Changed, Pick, Tasks};
use bca::sandbox::{self, DockerState, Sandbox};
use std::sync::{Arc, Mutex};

/// What the Setup Checklist shows for Isolated mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub docker: DockerState,
    pub image: String,
    /// The image's size in bytes once built.
    pub built: Option<u64>,
}

/// Asks Docker for its state and whether the agent image is built. Blocking (up to ~30 s when Docker hangs).
pub fn status() -> Status {
    let docker = sandbox::docker_state();
    let image = sandbox::image();
    let built = docker.running.then(|| sandbox::image_present(&image)).flatten();
    Status { docker, image, built }
}

/// An image build in progress (or the last one): its latest output line and how it ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Build {
    pub running: bool,
    pub line: String,
    /// `Some(Ok)` built, `Some(Err)` failed; `None` while running or before any build.
    pub done: Option<Result<(), String>>,
}

/// The app's one image build at a time.
#[derive(Default)]
pub struct Builder {
    state: Arc<Mutex<Build>>,
}

impl Builder {
    pub fn state(&self) -> Build {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Starts building the agent image on a thread of its own, unless a build is running. Returns at once.
    pub fn start(&self) {
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.running {
                return;
            }
            *s = Build { running: true, line: "Starting docker build…".into(), done: None };
        }
        let state = self.state.clone();
        std::thread::spawn(move || {
            let tag = sandbox::image();
            let progress = state.clone();
            let result = sandbox::build_image(&tag, &[], |line| {
                let line = line.trim();
                if !line.is_empty() {
                    progress.lock().unwrap_or_else(|e| e.into_inner()).line = line.chars().take(200).collect();
                }
            });
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.running = false;
            s.line = match &result {
                Ok(()) => format!("Built {tag}."),
                Err(e) => e.lines().next().unwrap_or("The build failed").to_string(),
            };
            s.done = Some(result);
        });
    }

    /// Builds the image now, on this thread, when it is missing (New Task's first isolated start). Waits for a
    /// build already running instead of starting a second one.
    pub fn ensure(&self) -> Result<(), String> {
        let tag = sandbox::image();
        if sandbox::image_present(&tag).is_some() {
            return Ok(());
        }
        self.start();
        loop {
            let s = self.state();
            if !s.running {
                return s.done.unwrap_or(Ok(()));
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
}

/// The default for new tasks in `project`.
pub fn project_default(cfg: &Config, project: &str) -> Sandbox {
    crate::projects::load(&cfg.home).sandbox(project)
}

/// Opens a terminal tab that signs `kind` (`claude` or `codex`) in inside a container with `project`'s home volume,
/// where every isolated agent of the project finds the sign-in (`bca sandbox login`).
pub fn sign_in(cfg: &Config, tasks: &Tasks, project: &str, kind: &str) -> Result<Changed, String> {
    if !matches!(kind, "claude" | "codex") {
        return Err(format!("Sign-in in the container is for Claude or Codex, not {kind}"));
    }
    if let Some(problem) = sandbox::docker_state().problem {
        return Err(problem);
    }
    let label = format!("Sign In ({kind}, isolated)");
    let changed = tasks.create(cfg, &bca::platform::home_dir().to_string_lossy(), &label, "terminal", Pick::default(), false)?;
    if let Some(name) = changed.agent.as_deref() {
        let line = format!(
            "{} sandbox login {} {kind}; exit",
            bca::launch::sh_quote(&cfg.bca_bin),
            bca::launch::sh_quote(project)
        );
        crate::setup::type_line(name, &line, &label)?;
    }
    Ok(changed)
}
