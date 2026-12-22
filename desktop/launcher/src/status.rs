// desktop/launcher/src/status.rs
// Real startup progress and lifecycle status (Phase 4 foundation).
//
// The splash screen, the tray menu, and any external observer read the SAME
// status model, so progress is always derived from actual startup stages,
// never from timers or estimates.
//
// Stages map 1:1 to the plan's splash list. Percent is stage-granular:
// (index of the current stage) / total while starting, 100 when running.
// Pre-staged runtimes make the Python/Node stages fast by design; they are
// still reported because they are real verification checkpoints.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const STAGE_COUNT: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    CheckingInstallation,
    VerifyingIntegrity,
    PreparingPython,
    PreparingNode,
    PreparingPlaywright,
    StartingBackend,
    StartingFrontend,
    CheckingServices,
    OpeningBrowser,
}

pub const STAGES: [Stage; STAGE_COUNT] = [
    Stage::CheckingInstallation,
    Stage::VerifyingIntegrity,
    Stage::PreparingPython,
    Stage::PreparingNode,
    Stage::PreparingPlaywright,
    Stage::StartingBackend,
    Stage::StartingFrontend,
    Stage::CheckingServices,
    Stage::OpeningBrowser,
];

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::CheckingInstallation => "Checking installation",
            Stage::VerifyingIntegrity => "Verifying application integrity",
            Stage::PreparingPython => "Preparing Python runtime",
            Stage::PreparingNode => "Preparing Node runtime",
            Stage::PreparingPlaywright => "Preparing Playwright browsers",
            Stage::StartingBackend => "Starting backend",
            Stage::StartingFrontend => "Starting frontend",
            Stage::CheckingServices => "Checking local services",
            Stage::OpeningBrowser => "Opening browser",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Stage::CheckingInstallation => "checking_installation",
            Stage::VerifyingIntegrity => "verifying_integrity",
            Stage::PreparingPython => "preparing_python",
            Stage::PreparingNode => "preparing_node",
            Stage::PreparingPlaywright => "preparing_playwright",
            Stage::StartingBackend => "starting_backend",
            Stage::StartingFrontend => "starting_frontend",
            Stage::CheckingServices => "checking_services",
            Stage::OpeningBrowser => "opening_browser",
        }
    }

    pub fn index(self) -> usize {
        STAGES.iter().position(|s| *s == self).unwrap_or(0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Starting,
    Running,
    Error,
}

impl Phase {
    pub fn key(&self) -> &'static str {
        match self {
            Phase::Stopped => "stopped",
            Phase::Starting => "starting",
            Phase::Running => "running",
            Phase::Error => "error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub phase: Phase,
    pub stage: Option<Stage>,
    pub detail: Option<String>,
}

impl Status {
    pub fn percent(&self) -> u8 {
        match self.phase {
            Phase::Running => 100,
            Phase::Starting => self
                .stage
                .map(|s| (s.index() * 100 / STAGE_COUNT) as u8)
                .unwrap_or(0),
            _ => 0,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({
            "phase": self.phase.key(),
            "stage": self.stage.map(|s| s.key()),
            "stage_index": self.stage.map(|s| s.index() + 1),
            "stages_total": STAGE_COUNT,
            "percent": self.percent(),
            "label": self.stage.map(|s| s.label()),
            "detail": self.detail,
        })
        .to_string()
    }
}

// Thread-safe reporter. The UI thread (WP4-2) will poll snapshot(); external
// observers (tests, tray status dialog) can read the JSON file. File writes
// are best-effort: a failing status file must never break startup.
pub struct Reporter {
    state: Mutex<Status>,
    file: Mutex<Option<PathBuf>>,
    // True while the browser-based first-run wizard is active. The native
    // Windows splash hides itself during setup so it cannot cover the wizard.
    #[cfg_attr(not(windows), allow(dead_code))]
    setup_active: AtomicBool,
}

impl Default for Reporter {
    fn default() -> Self {
        Self::new()
    }
}

impl Reporter {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(Status { phase: Phase::Stopped, stage: None, detail: None }),
            file: Mutex::new(None),
            setup_active: AtomicBool::new(false),
        }
    }

    pub fn set_status_file(&self, path: PathBuf) {
        {
            *self.file.lock().unwrap() = Some(path);
        }
        self.persist();
    }

    pub fn stage(&self, s: Stage) {
        self.update(Status { phase: Phase::Starting, stage: Some(s), detail: None });
        println!("[STAGE {}/{}] {}", s.index() + 1, STAGE_COUNT, s.label());
        crate::logger::info(&format!(
            "stage {}/{}: {}",
            s.index() + 1,
            STAGE_COUNT,
            s.label()
        ));
    }

    pub fn running(&self) {
        self.update(Status { phase: Phase::Running, stage: None, detail: None });
        crate::logger::info("launcher running");
    }

    pub fn error(&self, message: &str) {
        self.update(Status { phase: Phase::Error, stage: None, detail: Some(message.to_string()) });
        crate::logger::error(message);
    }

    pub fn stopped(&self) {
        self.update(Status { phase: Phase::Stopped, stage: None, detail: None });
        crate::logger::info("launcher stopped");
    }

    pub fn snapshot(&self) -> Status {
        self.state.lock().unwrap().clone()
    }

    /// Mark the first-run browser wizard as active/inactive. The native
    /// splash reads this to hide while the wizard is on screen.
    pub fn set_setup_active(&self, active: bool) {
        self.setup_active.store(active, Ordering::SeqCst);
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn setup_active(&self) -> bool {
        self.setup_active.load(Ordering::SeqCst)
    }

    fn update(&self, status: Status) {
        *self.state.lock().unwrap() = status;
        self.persist();
    }

    fn persist(&self) {
        let file = self.file.lock().unwrap().clone();
        if let Some(path) = file {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, self.snapshot().to_json());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_order_matches_plan() {
        assert_eq!(STAGES.len(), STAGE_COUNT);
        assert_eq!(STAGES[0], Stage::CheckingInstallation);
        assert_eq!(STAGES[8], Stage::OpeningBrowser);
    }

    #[test]
    fn percent_is_stage_granular_and_monotonic() {
        let mut last = 0;
        for s in STAGES {
            let st = Status { phase: Phase::Starting, stage: Some(s), detail: None };
            let p = st.percent();
            assert!(p >= last, "percent must never go backwards");
            last = p;
        }
        let running = Status { phase: Phase::Running, stage: None, detail: None };
        assert_eq!(running.percent(), 100);
    }

    #[test]
    fn json_contains_phase_and_label() {
        let st = Status { phase: Phase::Starting, stage: Some(Stage::StartingBackend), detail: None };
        let j = st.to_json();
        assert!(j.contains("\"starting\""));
        assert!(j.contains("Starting backend"));
        assert!(j.contains("\"stages_total\":9"));
    }
}
