//! Running a change in the terminal: progress, questions and Ctrl+C.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::ai::{choice, models};
use crate::changes::changer::Change;
use crate::changes::machine::RealMachine;
use crate::changes::updater::Updater;
use crate::commands::args::{AssistantArguments, RunArguments};
use crate::config::{choices, paths};
use crate::structures::{
    AnswerPart, AssistantChoice, AssistantRequest, ChangeResult, Emit, Event, Proposal, Step,
    Transfers, describe_transfers,
};
use crate::utils::{Control, Error, Result, lock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Checking,
    Downloading,
    Importing,
    Preparing,
    Building,
    Installing,
    Finding,
    Inspecting,
    Thinking,
    Trying,
    Proving,
    Ai,
}

impl Phase {
    fn text(self) -> &'static str {
        match self {
            Self::Checking => "Finding the newest release...",
            Self::Downloading => "Downloading...",
            Self::Importing => "Adding the files to Nix...",
            Self::Preparing => "Checking your configuration...",
            Self::Building => "Building...",
            Self::Installing => "Installing...",
            Self::Finding => "Looking it up...",
            Self::Inspecting => "Looking inside the release...",
            Self::Thinking => "Waiting for the assistant...",
            Self::Trying => "Building it and starting it once...",
            Self::Proving => "Making sure nothing else changes...",
            Self::Ai => "",
        }
    }

    /// Whether its lines are written over one another.
    fn is_live(self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Downloading | Self::Building | Self::Ai
        )
    }
}

/// Writes what happens to the error output.
struct Printer {
    verbose: bool,
    /// Whether it is a terminal, where lines can be written over.
    live: bool,
    shown: Option<Phase>,
    step: Option<Step>,
    running: Transfers,
}

impl Printer {
    fn new(verbose: bool) -> Self {
        Self {
            verbose,
            live: std::io::stderr().is_terminal(),
            shown: None,
            step: None,
            running: Transfers::new(),
        }
    }

    fn write(&mut self, event: Event) {
        let (phase, line) = match event {
            Event::Log(line) => {
                if self.verbose {
                    eprintln!("{line}");
                }
                return;
            }
            Event::Ai(part, text) => return self.write_answer(part, &text),
            Event::Failed(app, error) => {
                self.running
                    .retain(|(other, _)| other.as_ref() != Some(&app));
                let live = self.live && self.shown == Some(Phase::Downloading);
                eprintln!("{}{error}", if live { "\n" } else { "" });
                return;
            }
            Event::Cancelled(app) => {
                self.running
                    .retain(|(other, _)| other.as_ref() != Some(&app));
                return;
            }
            Event::Downloading(app, progress) => {
                match self.running.iter_mut().find(|(other, _)| *other == app) {
                    Some(running) => running.1 = progress,
                    None => self.running.push((app, progress)),
                }
                (Phase::Downloading, Some(describe_transfers(&self.running)))
            }
            Event::Step(step, _, text) => {
                if !self.live && self.step != Some(step) {
                    self.step = Some(step);
                    eprintln!("{}...", step.title());
                }
                let between = if text.is_empty() { "..." } else { ": " };
                let line = format!("{}{between}{text}", step.title());
                if !self.live {
                    self.shown = Some(Phase::Preparing);
                    return;
                }
                (Phase::Preparing, Some(line))
            }
            Event::Building(Some((done, total))) => {
                (Phase::Building, Some(format!("Building {done} of {total}")))
            }
            Event::Checking(_) if self.shown.is_some() => return,
            Event::Checking(_) => (Phase::Checking, None),
            Event::Preparing => (Phase::Preparing, None),
            Event::Importing => (Phase::Importing, None),
            Event::Building(None) => (Phase::Building, None),
            Event::Installing => (Phase::Installing, None),
            Event::Finding => (Phase::Finding, None),
            Event::Inspecting => (Phase::Inspecting, None),
            Event::Thinking(_) | Event::Comparing(_) => (Phase::Thinking, None),
            Event::Trying(_) => (Phase::Trying, None),
            Event::Proving => (Phase::Proving, None),
            Event::Waiting(_)
            | Event::Downloaded(_)
            | Event::Board(_)
            | Event::Pieces(..)
            | Event::Paused
            | Event::Found(_)
            | Event::Asking => return,
        };
        if let Some(line) = line.filter(|_| self.live) {
            eprint!("\r\x1b[K{line}");
        } else if self.shown != Some(phase) {
            if self.live && self.shown.is_some_and(Phase::is_live) {
                eprintln!();
            }
            eprintln!("{}", phase.text());
        }
        self.shown = Some(phase);
    }

    fn write_answer(&mut self, part: AnswerPart, text: &str) {
        // The answer itself is long, and shown before anything is installed.
        if !self.verbose && !(self.live && part != AnswerPart::Answer) {
            return;
        }
        let heading = if part == AnswerPart::Problem {
            "\nThat did not work:\n"
        } else {
            ""
        };
        if self.live {
            eprint!("\x1b[2m{heading}{text}\x1b[0m");
        } else {
            eprint!("{heading}{text}");
        }
        self.shown = Some(Phase::Ai);
    }
}

/// A question in the terminal. `control` ends it when it is stopped.
pub fn agree(question: &str, given: &RunArguments, control: &Control) -> bool {
    if given.yes {
        return true;
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("Not a terminal, so nothing was installed. Use --yes to skip the questions.");
        return false;
    }
    print!("\n{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let (answer, wait) = channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        let _ = answer.send(line);
    });
    loop {
        match wait.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => return ["y", "yes"].contains(&line.trim().to_lowercase().as_str()),
            Err(RecvTimeoutError::Timeout) if !control.stopped() => (),
            Err(_) => return false,
        }
    }
}

/// An updater that writes to the terminal and that Ctrl+C cancels.
pub fn start(repo: PathBuf, given: &RunArguments) -> Result<Updater> {
    let (limit, cores) = choices::load_limits(&paths::state_path());
    let control = Control::new(given.limit.unwrap_or(limit), given.cores.unwrap_or(cores));
    let printer = Mutex::new(Printer::new(given.verbose));
    let emit: Emit = Arc::new(move |event| lock(&printer).write(event));
    let state = paths::state_path();
    Ok(Updater::new(
        repo,
        state,
        control,
        Arc::new(RealMachine),
        emit,
    ))
}

/// Run something that Ctrl+C can cancel.
pub fn run<T>(updater: &Arc<Updater>, task: impl FnOnce() -> Result<T>) -> Result<T> {
    let cancelled = updater.clone();
    let handler = ctrlc::set_handler(move || {
        cancelled.cancel();
    });
    if let Err(error) = handler {
        log::warn!("Ctrl+C cannot cancel this: {error}");
    }
    let result = task();
    if result.is_err() {
        eprintln!();
    }
    result
}

/// The assistant to use, None when there is none.
pub fn choose_assistant(given: &AssistantArguments) -> Result<Option<AssistantChoice>> {
    let asked = AssistantRequest::from(given);
    if let Some(assistant) = asked.assistant
        && !choice::find_installed().contains(&assistant)
    {
        return Err(Error::new(format!(
            "{} is not installed",
            assistant.command()
        )));
    }
    let Some(chosen) = choices::load_choice(&paths::state_path(), &asked) else {
        return Ok(None);
    };
    let models = models::fetch(chosen.assistant);
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    let efforts = models::find_efforts(&models, &chosen.model);
    for (asked, got, known) in [
        (&asked.model, &chosen.model, ids),
        (&asked.effort, &chosen.effort, efforts),
    ] {
        if let Some(asked) = asked.as_ref().filter(|asked| *asked != got) {
            return Err(Error::new(format!(
                "{} has no '{asked}'; choose from: {}",
                chosen.assistant.name(),
                known.join(", ")
            )));
        }
    }
    Ok(Some(chosen))
}

/// Change the configuration, asking before anything is installed.
pub fn run_change(change: Box<dyn Change>, given: &RunArguments) -> Result<ChangeResult> {
    let updater = Arc::new(start(paths::repo_path(), given)?);
    let (control, asked) = (updater.control.clone(), given.clone());
    let confirm = move |proposal: &Proposal| {
        let (title, content) = &proposal.details;
        println!(
            "\n\n{title}:\n\n{content}\n\n{}\n\n{}",
            proposal.heading, proposal.text
        );
        agree(&format!("{}?", proposal.action), &asked, &control)
    };
    run(&updater, || change.run(updater.clone(), Arc::new(confirm)))
}
