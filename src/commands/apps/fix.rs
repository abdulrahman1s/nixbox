use crate::changes::apps::fix::Fixer;
use crate::commands::args::FixArguments;
use crate::commands::terminal::{choose_assistant, run_change};
use crate::config::registry;
use crate::structures::ChangeResult;
use crate::utils::{Error, MOST_PICTURES, Result, prepare_picture};

pub fn run(given: &FixArguments) -> Result<()> {
    let app = registry::find(&given.name).filter(|app| app.added);
    let app = app.ok_or_else(|| {
        Error::new(format!(
            "'{}' is not an app that `nixbox add` added",
            given.name
        ))
    })?;
    if !app.fixable {
        return Err(Error::new(format!(
            "{} is not a program from GitHub, so it cannot be tried and fixed",
            app.name
        )));
    }
    if given.image.len() > MOST_PICTURES {
        return Err(Error::new(format!("at most {MOST_PICTURES} pictures")));
    }
    let mut pictures = Vec::new();
    for file in &given.image {
        let unusable = |reason: String| Error::new(format!("{}: {reason}", file.display()));
        let data = std::fs::read(file).map_err(|error| unusable(error.to_string()))?;
        pictures.push(prepare_picture(&data).map_err(|error| unusable(error.to_string()))?);
    }
    let fixer = Fixer {
        id: app.id.clone(),
        complaint: given.problem.clone(),
        grants: None,
        pictures,
        assistant: choose_assistant(&given.assistant)?,
    };
    if let ChangeResult::Changed { name, next_boot } = run_change(Box::new(fixer), &given.run)? {
        let how = if next_boot {
            "Restart to use it."
        } else {
            "Reopen it to use the new version."
        };
        println!("{name} is changed. {how}");
    }
    Ok(())
}
