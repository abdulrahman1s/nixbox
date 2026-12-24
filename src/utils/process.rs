//! Running other programs.

use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

/// What a program that has ended left behind.
#[derive(Debug, Default)]
pub struct Output {
    pub code: i32,
    pub out: String,
    pub err: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == 0
    }
}

/// -1 for a program that was stopped by a signal.
pub fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

pub fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Run a program to its end.
pub fn run(command: &mut Command) -> io::Result<Output> {
    let output = command.stdin(Stdio::null()).output()?;
    Ok(Output {
        code: exit_code(output.status),
        out: lossy(output.stdout),
        err: lossy(output.stderr),
    })
}

pub fn command<S: AsRef<std::ffi::OsStr>>(words: &[S]) -> Command {
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]);
    command
}

pub fn git(folder: &Path, words: &[&str]) -> io::Result<Output> {
    run(Command::new("git").args(words).current_dir(folder))
}

/// The lines of a stream. A line that draws over itself, as progress bars do,
/// counts as several.
pub fn lines(stream: impl Read) -> impl Iterator<Item = String> {
    let mut stream = io::BufReader::new(stream);
    let mut rest: std::collections::VecDeque<String> = Default::default();
    std::iter::from_fn(move || {
        if rest.is_empty() {
            let mut bytes = Vec::new();
            if stream.read_until(b'\n', &mut bytes).ok()? == 0 {
                return None;
            }
            let text = lossy(bytes);
            let text = text.strip_suffix('\n').unwrap_or(&text);
            rest.extend(
                text.strip_suffix('\r')
                    .unwrap_or(text)
                    .split('\r')
                    .map(str::to_owned),
            );
        }
        rest.pop_front()
    })
}

/// The program of that name on the PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    which_in(name, &std::env::var("PATH").unwrap_or_default())
}

pub fn which_in(name: &str, path: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    if name.is_empty() || name.contains('/') {
        return None;
    }
    let runs = |file: &PathBuf| {
        file.metadata()
            .is_ok_and(|about| about.is_file() && about.permissions().mode() & 0o111 != 0)
    };
    path.split(':')
        .filter(|folder| !folder.is_empty())
        .map(|folder| Path::new(folder).join(name))
        .find(runs)
}

/// Do `work` for all items, `workers` at a time. The answers keep the order.
pub fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (work, next) = (&work, &next);
    let mut found: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers.min(items.len()))
            .map(|_| {
                scope.spawn(move || {
                    let mut mine = Vec::new();
                    loop {
                        let place = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(place) else {
                            return mine;
                        };
                        mine.push((place, work(item)));
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    found.sort_by_key(|(place, _)| *place);
    found.into_iter().map(|(_, answer)| answer).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_of_a_stream() {
        assert_eq!(
            lines(&b"a\nb\r\nc\rd\n\xffe"[..]).collect::<Vec<_>>(),
            ["a", "b", "c", "d", "\u{fffd}e"]
        );
    }

    #[test]
    fn answers_keep_their_order() {
        let items: Vec<u64> = (0..50).collect();
        assert_eq!(
            parallel_map(&items, 8, |item| item * 2),
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
    }
}
