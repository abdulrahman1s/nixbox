use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand};

use crate::config::choices;
use crate::structures::{ASSISTANTS, Assistant, AssistantRequest, EFFORTS};
use crate::utils::{captures, group, regex};

/// An app store for your NixOS configuration.
///
/// Without a command it opens the window. In a terminal:
///
///   nixbox search video editor   look for an app in nixpkgs
///   nixbox add vlc               install an app from nixpkgs, in a sandbox when it opens windows
///   nixbox add <GitHub link>     package an app with Claude or Codex and install it
///   nixbox remove gparted        take an app out of the configuration
///   nixbox permissions           what each app may use; name one to change it
///   nixbox check                 what is installed and what is newer
///   nixbox update claude codex   update only these apps, 3 downloads at a time
///   nixbox update --all          update every pinned app
///   nixbox notes codex           what changed since the installed version
///   nixbox system                install the full system update
///   nixbox github                new commits, and whether they are built and cached
///   nixbox fix <app> "problem"   have an added app repaired
///   nixbox activity              screen time, resources and permissions used by your apps
///   nixbox history               what was changed and when
///   nixbox undo 1                take an entry of the history back
#[derive(Debug, Parser)]
#[command(
    name = "nixbox",
    version,
    verbatim_doc_comment,
    infer_long_args = true,
    disable_help_subcommand = true
)]
pub struct Arguments {
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Arguments {
    /// The arguments of this process. Wrong ones end it.
    pub fn read() -> Self {
        Self::try_parse()
            .and_then(Self::check)
            .unwrap_or_else(|error| error.exit())
    }

    fn check(self) -> Result<Self, clap::Error> {
        if let Some(Command::Update(given)) = &self.command
            && given.names.is_empty() != given.all
        {
            let mut command = Self::command();
            command.build();
            let command = command.find_subcommand_mut("update");
            let text = "name the apps to update, or use --all";
            return Err(match command {
                Some(update) => update.error(ErrorKind::ArgumentConflict, text),
                None => clap::Error::raw(ErrorKind::ArgumentConflict, text),
            });
        }
        Ok(self)
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List the apps and their newest versions
    Check,
    /// Update the named apps
    Update(UpdateArguments),
    /// Install the full system update
    System(SystemArguments),
    /// Show new commits and the state of CI and the cache
    Github,
    /// Install an app from nixpkgs, or from its GitHub page
    Add(AddArguments),
    /// Look for an app in nixpkgs
    Search(SearchArguments),
    /// Show or change what an app may use
    Permissions(PermissionArguments),
    /// Remove an installed app
    Remove(RemoveArguments),
    /// Repair an app that was added from GitHub
    Fix(FixArguments),
    /// Show what apps used: screen time, resources and permissions
    Activity(ActivityArguments),
    /// List what was updated, added and removed
    History,
    /// Take back an entry of the history
    Undo(UndoArguments),
    /// Show the release notes since the installed version
    Notes(NotesArguments),
}

#[derive(Debug, Args)]
pub struct UpdateArguments {
    #[arg(value_name = "APP")]
    pub names: Vec<String>,
    /// Every app with a newer version
    #[arg(long)]
    pub all: bool,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct SystemArguments {
    /// GitHub's newest commit, even when CI has not built it
    #[arg(long)]
    pub newest: bool,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct AddArguments {
    /// A package of nixpkgs such as vlc, or a link such as https://github.com/sharkdp/hyperfine
    #[arg(value_name = "APP")]
    pub link: String,
    /// Let it run without a sandbox even if it opens windows; it can then read your files
    #[arg(long)]
    pub no_sandbox: bool,
    #[command(flatten)]
    pub assistant: AssistantArguments,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct SearchArguments {
    /// Its name, or what it is
    #[arg(required = true)]
    pub words: Vec<String>,
    /// How many to list
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub most: usize,
}

#[derive(Debug, Args)]
pub struct PermissionArguments {
    #[arg(value_name = "APP")]
    pub name: Option<String>,
    /// For example webcam or Downloads; can be given more than once
    #[arg(long, value_name = "NAME")]
    pub allow: Vec<String>,
    /// Can be given more than once
    #[arg(long, value_name = "NAME")]
    pub deny: Vec<String>,
    /// Let Claude or Codex say what to allow and what to deny; you decide
    #[arg(long)]
    pub suggest: bool,
    #[command(flatten)]
    pub assistant: AssistantArguments,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct RemoveArguments {
    #[arg(value_name = "APP")]
    pub name: String,
    #[command(flatten)]
    pub assistant: AssistantArguments,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct FixArguments {
    #[arg(value_name = "APP")]
    pub name: String,
    /// What goes wrong, in your own words
    pub problem: String,
    /// A screenshot that shows the problem; can be given more than once
    #[arg(long, value_name = "FILE")]
    pub image: Vec<std::path::PathBuf>,
    #[command(flatten)]
    pub assistant: AssistantArguments,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct UndoArguments {
    /// Its number in the history; 1 is the newest
    #[arg(default_value_t = 1)]
    pub number: usize,
    #[command(flatten)]
    pub run: RunArguments,
}

#[derive(Debug, Args)]
pub struct ActivityArguments {
    /// Only this one, with more details
    #[arg(value_name = "APP")]
    pub name: Option<String>,
    /// How many days back, today included
    #[arg(long, value_name = "N", default_value_t = 7, value_parser = clap::value_parser!(i32).range(1..=3650))]
    pub days: i32,
}

#[derive(Debug, Args)]
pub struct NotesArguments {
    #[arg(value_name = "APP")]
    pub name: String,
}

#[derive(Debug, Clone, Default, Args)]
pub struct AssistantArguments {
    /// Which assistant to use
    #[arg(long, value_parser = ASSISTANTS.map(Assistant::command))]
    pub ai: Option<String>,
    /// Its model, e.g. opus; default: automatic
    #[arg(long)]
    pub model: Option<String>,
    /// How long it thinks; default: automatic
    #[arg(long, value_parser = EFFORTS.map(|(id, _)| id))]
    pub effort: Option<String>,
}

impl From<&AssistantArguments> for AssistantRequest {
    fn from(given: &AssistantArguments) -> Self {
        Self {
            assistant: given.ai.as_deref().and_then(Assistant::named),
            model: given.model.clone(),
            effort: given.effort.clone(),
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct RunArguments {
    /// Download speed, e.g. 500k or 2M; 0 for none
    #[arg(long, value_name = "SPEED", value_parser = parse_limit)]
    pub limit: Option<u64>,
    /// Processor cores for building; 0 for all
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(..=choices::processors()))]
    pub cores: Option<u64>,
    /// Install without asking
    #[arg(short, long)]
    pub yes: bool,
    /// Show the build output
    #[arg(short, long)]
    pub verbose: bool,
}

/// `500k`, `2M` or `1.5M` per second; 0 for no limit.
pub fn parse_limit(text: &str) -> Result<u64, String> {
    let speed = regex!(r"\A(\d+(?:\.\d+)?)\s*([kKmM]?)(?:B(?:/s)?)?\z");
    let invalid = || format!("'{text}' is not a speed; use for example 500k or 2M");
    let found = captures(speed, text.trim()).ok_or_else(invalid)?;
    let number: f64 = group(&found, 1).parse().map_err(|_| invalid())?;
    let unit = match group(&found, 2) {
        "" => 1.0,
        "k" | "K" => 1e3,
        _ => 1e6,
    };
    Ok((number * unit) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_fit_together() {
        Arguments::command().debug_assert();
    }

    #[test]
    fn limits() {
        assert_eq!(
            ["0", "500k", "1.5M", "2MB/s"].map(parse_limit),
            [Ok(0), Ok(500_000), Ok(1_500_000), Ok(2_000_000)]
        );
        assert!(parse_limit("fast").is_err());
    }

    #[test]
    fn what_can_be_written() {
        let read =
            |line: &str| Arguments::try_parse_from(line.split(' ')).and_then(Arguments::check);
        for line in [
            "nixbox",
            "nixbox update a b --lim 2M -y",
            "nixbox update --all --cores 0",
            "nixbox permissions a --allow x --allow y --deny z",
            "nixbox undo",
            "nixbox activity --days 30",
        ] {
            assert!(read(line).is_ok(), "{line}");
        }
        for line in [
            "nixbox update",
            "nixbox update --all a",
            "nixbox search",
            "nixbox add x --effort odd",
            "nixbox add x --cores 100000",
        ] {
            assert_eq!(read(line).unwrap_err().exit_code(), 2, "{line}");
        }
    }
}
