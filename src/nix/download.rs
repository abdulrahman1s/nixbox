//! Resumable downloads for connections that are slow, capped or drop out.
//!
//! A partial file is kept until it is complete and matches its checksum, so
//! pausing, cancelling, losing the connection or rebooting never starts it over.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::structures::{Download, Progress, Transfer};
use crate::utils::{
    Control, Error, Headers, Meter, Result, has_hash, http, last_chars, parse_sri, process, to_hex,
};

/// Consecutive attempts that brought no data before giving up, about 5 minutes.
const MAX_ATTEMPTS: u32 = 12;

const MAX_WAIT: u64 = 30;

fn nix_store(words: &[&str]) -> Result<Result<PathBuf, String>> {
    let done = process::run(Command::new("nix-store").args(words))
        .map_err(|error| Error::new(format!("cannot start nix-store: {error}")))?;
    Ok(if done.success() {
        Ok(PathBuf::from(done.out.trim()))
    } else {
        Err(done.err.trim().to_owned())
    })
}

/// Where fetchurl keeps this file, whether or not it exists yet.
fn store_path(download: &Download) -> Result<PathBuf> {
    let (algorithm, digest) =
        parse_sri(&download.hash).ok_or_else(|| Error::new("the release has no valid checksum"))?;
    nix_store(&[
        "--print-fixed-path",
        algorithm,
        &to_hex(&digest),
        download.name(),
    ])?
    .map_err(Error::new)
}

fn add_to_store(file: &Path, download: &Download) -> Result<()> {
    let algorithm = parse_sri(&download.hash).map_or("sha256", |(algorithm, _)| algorithm);
    match nix_store(&["--add-fixed", algorithm, &file.to_string_lossy()])? {
        Ok(_) => Ok(()),
        Err(reason) => Err(Error::new(format!(
            "Nix did not accept the file: {}",
            last_chars(&reason, 300)
        ))),
    }
}

/// Why one attempt ended early.
enum Miss {
    Stopped,
    Server(Error),
    /// This computer cannot keep the file.
    Here(io::Error),
}

/// Downloads one file. `report` is called about four times a second.
pub struct Fetcher<'a> {
    control: &'a Control,
    report: &'a mut dyn FnMut(Progress),
    /// How long a second is, for tests.
    pub second: Duration,
    headers: Headers,
    meter: Meter,
    last_report: Option<Instant>,
}

pub fn size_of(file: &Path) -> u64 {
    file.metadata().map_or(0, |about| about.len())
}

fn unwritable(error: io::Error) -> Error {
    Error::new(format!("cannot write the download: {error}"))
}

impl<'a> Fetcher<'a> {
    pub fn new(
        control: &'a Control,
        headers: Headers,
        report: &'a mut dyn FnMut(Progress),
    ) -> Self {
        Fetcher {
            control,
            report,
            second: Duration::from_secs(1),
            headers,
            meter: Meter::default(),
            last_report: None,
        }
    }

    fn tell(&mut self, state: Transfer, done: u64, total: Option<u64>, wait: u64, force: bool) {
        if force
            || self
                .last_report
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(250))
        {
            self.last_report = Some(Instant::now());
            let speed = if state == Transfer::Downloading {
                self.meter.speed()
            } else {
                0.0
            };
            (self.report)(Progress {
                state,
                done,
                total,
                speed,
                wait,
            });
        }
    }

    /// Bring `target` to completion, continuing whatever it holds.
    pub fn fetch(&mut self, url: &str, target: &Path, size: Option<u64>) -> Result<()> {
        let (mut attempts, mut size) = (0, size.filter(|size| *size > 0));
        loop {
            let done = size_of(target);
            self.wait_while_paused(done, size)?;
            if let Some(size) = size {
                if done > size {
                    fs::remove_file(target).map_err(unwritable)?; // not this file
                    continue;
                }
                if done == size {
                    return Ok(());
                }
            }
            let error = match self.attempt(url, target, done, size) {
                Ok((true, _)) => return Ok(()),
                Ok((false, known)) => {
                    size = known;
                    "the connection was closed".to_owned()
                }
                Err(Miss::Stopped) => return Err(Error::Cancelled),
                Err(Miss::Here(error)) => return Err(unwritable(error)),
                Err(Miss::Server(Error::Status { code: 416, .. })) if done > 0 => {
                    if size.is_none() {
                        return Ok(()); // nothing left to send; the checksum decides
                    }
                    fs::remove_file(target).map_err(unwritable)?;
                    continue;
                }
                Err(Miss::Server(error @ Error::Status { code, .. }))
                    if code < 500 && code != 408 && code != 429 =>
                {
                    return Err(Error::BadFile(error.to_string()));
                }
                Err(Miss::Server(error)) => error.to_string(),
            };

            let progressed = size_of(target) > done;
            if self.control.paused() || self.control.stopped() {
                continue;
            }
            attempts = if progressed { 1 } else { attempts + 1 };
            if attempts >= MAX_ATTEMPTS {
                return Err(Error::new(format!(
                    "{error}. The part already downloaded is kept; try again later"
                )));
            }
            self.back_off(attempts, target, size)?;
        }
    }

    /// Whether the file is complete, and its size as far as it is known.
    fn attempt(
        &mut self,
        url: &str,
        target: &Path,
        mut done: u64,
        mut size: Option<u64>,
    ) -> Result<(bool, Option<u64>), Miss> {
        let mut headers = self.headers.clone();
        if done > 0 {
            headers.push(("Range".into(), format!("bytes={done}-")));
        }
        let response = http::open(url, &headers).map_err(Miss::Server)?;
        if done > 0 && response.status() != 206 {
            done = 0; // this server cannot continue a file
        }
        if let Some(length) = http::content_length(&response) {
            size = Some(done + length); // it knows better than any list
        }
        let mut output = OpenOptions::new()
            .create(true)
            .write(true)
            .append(done > 0)
            .truncate(done == 0)
            .open(target)
            .map_err(Miss::Here)?;
        let mut body = response.into_body().into_reader();
        self.tell(Transfer::Downloading, done, size, 0, true);
        loop {
            self.control.check().map_err(|_| Miss::Stopped)?;
            if self.control.paused() {
                return Ok((false, size));
            }
            let chunk = self.control.chunk();
            self.control.throttle(chunk);
            let mut data = Vec::with_capacity(chunk as usize);
            let result = body.by_ref().take(chunk).read_to_end(&mut data);
            // What came before a connection broke is worth keeping.
            output.write_all(&data).map_err(Miss::Here)?;
            done += data.len() as u64;
            result.map_err(|error| Miss::Server(error.into()))?;
            if data.is_empty() {
                break;
            }
            self.meter.add(data.len() as u64);
            self.tell(Transfer::Downloading, done, size, 0, false);
        }
        // A dropped connection can look like a normal end of file.
        Ok((size.is_none_or(|size| done >= size), size))
    }

    fn wait_while_paused(&mut self, done: u64, size: Option<u64>) -> Result<()> {
        self.control.check()?;
        while self.control.paused() {
            self.tell(Transfer::Paused, done, size, 0, true);
            self.control.leave(); // another download can go on meanwhile
            self.control.wait_while_paused();
            self.control.check()?;
            let control = self.control;
            control.enter(|| self.tell(Transfer::Waiting, done, size, 0, true))?;
        }
        Ok(())
    }

    fn back_off(&mut self, attempt: u32, target: &Path, size: Option<u64>) -> Result<()> {
        let done = size_of(target);
        for left in (1..=MAX_WAIT.min(1 << (attempt - 1))).rev() {
            self.control.check()?;
            if self.control.paused() {
                break;
            }
            self.tell(Transfer::Reconnecting, done, size, left, true);
            self.control.sleep(self.second);
        }
        Ok(())
    }
}

/// The partial file; named by checksum, so another release never mixes in.
pub fn partial_path(folder: &Path, app_id: &str, download: &Download) -> PathBuf {
    let key: String = download
        .hash
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    folder
        .join(app_id)
        .join(last_chars(&key, 16))
        .join(download.name())
}

pub fn partial_size(download: &Download, app_id: &str, folder: &Path) -> u64 {
    size_of(&partial_path(folder, app_id, download))
}

/// Download into the Nix store under the path fetchurl expects.
pub fn fetch_to_store(
    item: &Download,
    app_id: &str,
    folder: &Path,
    control: &Control,
    report: &mut dyn FnMut(Progress),
) -> Result<()> {
    if store_path(item)?.exists() {
        return Ok(());
    }
    fetch_and_add(item, app_id, folder, control, report, &|file| {
        add_to_store(file, item)
    })
}

fn fetch_and_add(
    item: &Download,
    app_id: &str,
    folder: &Path,
    control: &Control,
    report: &mut dyn FnMut(Progress),
    add: &dyn Fn(&Path) -> Result<()>,
) -> Result<()> {
    let target = partial_path(folder, app_id, item);
    let (own, all) = (target.parent().unwrap_or(folder), folder.join(app_id));
    // Partial files of releases that have since been replaced.
    for old in fs::read_dir(&all)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|old| old.path() != own)
    {
        fs::remove_dir_all(old.path()).map_err(unwritable)?;
    }
    fs::create_dir_all(own).map_err(unwritable)?;
    for last_try in [false, true] {
        Fetcher::new(control, Vec::new(), report).fetch(&item.url, &target, item.size)?;
        if has_hash(&target, &item.hash).map_err(unwritable)? {
            break;
        }
        fs::remove_file(&target).map_err(unwritable)?;
        if last_try {
            return Err(Error::new("the file does not match its official checksum"));
        }
    }
    add(&target)?;
    fs::remove_dir_all(own).map_err(unwritable)
}

#[cfg(test)]
pub mod tests {
    use std::collections::VecDeque;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use sha2::{Digest, Sha256};

    use super::*;

    /// What a request gets.
    #[derive(Clone, Copy)]
    pub enum Step {
        All,
        Status(u16),
        /// So many bytes, then the connection ends.
        Part(usize),
    }

    fn data() -> Vec<u8> {
        (0..1 << 20).map(|number: u32| number as u8).collect()
    }

    pub fn sri(data: &[u8]) -> String {
        format!("sha256-{}", BASE64_STANDARD.encode(Sha256::digest(data)))
    }

    /// `answer(path, first byte asked for)` gives the status, the body and how
    /// much of it to send. The thread ends with the tests.
    pub fn serve(
        answer: impl Fn(&str, Option<usize>) -> (u16, Vec<u8>, usize) + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answer = Arc::new(answer);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let answer = answer.clone();
                thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap())
                        .lines()
                        .map_while(Result::ok);
                    let path = lines
                        .next()
                        .unwrap_or_default()
                        .split(' ')
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    let headers: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
                    let from = headers.iter().find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("range: bytes=")?
                            .strip_suffix('-')?
                            .parse()
                            .ok()
                    });
                    let (status, body, size) = answer(&path, from);
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let mut stream = stream;
                    let _ = stream
                        .write_all(head.as_bytes())
                        .and_then(|()| stream.write_all(&body[..size.min(body.len())]));
                });
            }
        });
        address
    }

    /// Serves one file badly: `plan` holds what each request does in turn.
    struct Server {
        url: String,
        seen: Arc<Mutex<Vec<Option<usize>>>>,
    }

    impl Server {
        fn new(plan: Vec<Step>, ranges: bool, data: Vec<u8>) -> Self {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (asked, plan) = (seen.clone(), Mutex::new(VecDeque::from(plan)));
            let url = serve(move |_, from| {
                asked.lock().unwrap().push(from);
                let step = plan.lock().unwrap().pop_front().unwrap_or(Step::All);
                let start = from.filter(|_| ranges).unwrap_or(0);
                let (status, body) = (if start > 0 { 206 } else { 200 }, data[start..].to_vec());
                match step {
                    Step::All => (status, body, usize::MAX),
                    Step::Status(code) => (code, Vec::new(), 0),
                    Step::Part(size) => (status, body, size),
                }
            });
            Self {
                url: url + "/file.bin",
                seen,
            }
        }

        fn seen(&self) -> Vec<Option<usize>> {
            self.seen.lock().unwrap().clone()
        }
    }

    struct Case {
        folder: tempfile::TempDir,
        states: Mutex<Vec<Progress>>,
    }

    impl Case {
        fn new() -> Self {
            Self {
                folder: tempfile::tempdir().unwrap(),
                states: Default::default(),
            }
        }

        fn target(&self) -> PathBuf {
            self.folder.path().join("file.bin")
        }

        fn fetch(
            &self,
            control: &Control,
            server: &Server,
            target: &Path,
            size: Option<u64>,
        ) -> Result<()> {
            let mut report = |progress| self.states.lock().unwrap().push(progress);
            let mut fetcher = Fetcher::new(control, Vec::new(), &mut report);
            fetcher.second = Duration::from_millis(1);
            fetcher.fetch(&server.url, target, size)
        }

        fn simple(&self, server: &Server) -> Result<()> {
            self.fetch(&Control::default(), server, &self.target(), Some(1 << 20))
        }
    }

    #[test]
    fn dropped_connections_continue_where_they_stopped() {
        let (case, server) = (
            Case::new(),
            Server::new(
                vec![
                    Step::Part(300_000),
                    Step::Part(200_000),
                    Step::Status(503),
                    Step::All,
                ],
                true,
                data(),
            ),
        );
        case.simple(&server).unwrap();
        assert!(fs::read(case.target()).unwrap() == data());
        assert_eq!(
            server.seen(),
            [None, Some(300_000), Some(500_000), Some(500_000)]
        );
        assert!(
            case.states
                .lock()
                .unwrap()
                .iter()
                .any(|told| told.state == Transfer::Reconnecting)
        );
    }

    #[test]
    fn continues_after_a_restart() {
        let (case, server) = (Case::new(), Server::new(vec![], true, data()));
        fs::write(case.target(), &data()[..700_000]).unwrap();
        case.simple(&server).unwrap();
        assert!(fs::read(case.target()).unwrap() == data());
        assert_eq!(server.seen(), [Some(700_000)]);
    }

    #[test]
    fn server_without_ranges_starts_over() {
        let (case, server) = (Case::new(), Server::new(vec![], false, data()));
        fs::write(case.target(), [b'x'; 1000]).unwrap();
        case.simple(&server).unwrap();
        assert!(fs::read(case.target()).unwrap() == data());
    }

    #[test]
    fn unknown_size() {
        let (case, server) = (
            Case::new(),
            Server::new(vec![Step::Part(300_000), Step::All], true, data()),
        );
        case.fetch(&Control::default(), &server, &case.target(), None)
            .unwrap();
        assert!(fs::read(case.target()).unwrap() == data());
    }

    #[test]
    fn missing_file_fails_at_once() {
        let (case, server) = (
            Case::new(),
            Server::new(vec![Step::Status(404)], true, data()),
        );
        assert_eq!(
            case.simple(&server),
            Err(Error::BadFile("the server answered 404".into()))
        );
        assert_eq!(server.seen().len(), 1);
    }

    #[test]
    fn gives_up_but_keeps_the_part() {
        let plan = std::iter::once(Step::Part(300_000))
            .chain([Step::Status(503); 50])
            .collect();
        let (case, server) = (Case::new(), Server::new(plan, true, data()));
        assert!(
            case.simple(&server)
                .unwrap_err()
                .to_string()
                .contains("kept")
        );
        assert_eq!(size_of(&case.target()), 300_000);
    }

    #[test]
    fn pause_then_resume() {
        let (case, server, control) = (
            Case::new(),
            Server::new(vec![], true, data()),
            Control::new(2_000_000, 0),
        );
        thread::scope(|scope| {
            let worker =
                scope.spawn(|| case.fetch(&control, &server, &case.target(), Some(1 << 20)));
            thread::sleep(Duration::from_millis(150));
            control.pause();
            thread::sleep(Duration::from_millis(200));
            let held = size_of(&case.target());
            thread::sleep(Duration::from_millis(200));
            assert_eq!(size_of(&case.target()), held);
            assert!(0 < held && held < 1 << 20);
            assert_eq!(
                case.states.lock().unwrap().last().unwrap().state,
                Transfer::Paused
            );
            control.set_limit(0);
            control.resume();
            worker.join().unwrap().unwrap();
        });
        assert!(fs::read(case.target()).unwrap() == data());
    }

    #[test]
    fn cancel_while_paused_keeps_the_part() {
        let (case, server, control) = (
            Case::new(),
            Server::new(vec![], true, data()),
            Control::default(),
        );
        fs::write(case.target(), &data()[..5000]).unwrap();
        control.pause();
        let other = control.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            other.stop();
        });
        assert_eq!(
            case.fetch(&control, &server, &case.target(), Some(1 << 20)),
            Err(Error::Cancelled)
        );
        assert_eq!(size_of(&case.target()), 5000);
    }

    #[test]
    fn side_by_side_downloads_share_the_limit() {
        let (case, server, control) = (
            Case::new(),
            Server::new(vec![], true, data()),
            Control::new(2_000_000, 0),
        );
        let (start, targets) = (
            Instant::now(),
            ["one", "two"].map(|name| case.folder.path().join(name)),
        );
        thread::scope(|scope| {
            for target in &targets {
                let control = control.child();
                let (case, server) = (&case, &server);
                scope.spawn(move || case.fetch(&control, server, target, Some(1 << 20)).unwrap());
            }
        });
        assert!(start.elapsed().as_secs_f64() > 2.0 * f64::from(1 << 20) / 2e6 * 0.8);
        assert!(
            targets
                .iter()
                .all(|target| fs::read(target).unwrap() == data())
        );
    }

    #[test]
    fn speed_limit() {
        let (case, server, start) = (
            Case::new(),
            Server::new(vec![], true, data()),
            Instant::now(),
        );
        case.fetch(
            &Control::new(1_000_000, 0),
            &server,
            &case.target(),
            Some(1 << 20),
        )
        .unwrap();
        assert!((0.85..3.0).contains(&start.elapsed().as_secs_f64()));
    }

    fn into_store(case: &Case, server: &Server, held: Option<&[u8]>) -> Result<Vec<Vec<u8>>> {
        let item = Download {
            url: server.url.clone(),
            hash: sri(&data()),
            size: Some(1 << 20),
        };
        if let Some(held) = held {
            let part = partial_path(case.folder.path(), "app", &item);
            fs::create_dir_all(part.parent().unwrap()).unwrap();
            fs::write(part, held).unwrap();
        }
        let added = Mutex::new(Vec::new());
        fetch_and_add(
            &item,
            "app",
            case.folder.path(),
            &Control::default(),
            &mut |_| (),
            &|file| {
                added.lock().unwrap().push(fs::read(file).unwrap());
                Ok(())
            },
        )?;
        Ok(added.into_inner().unwrap())
    }

    #[test]
    fn damaged_part_is_downloaded_again() {
        assert!(
            into_store(
                &Case::new(),
                &Server::new(vec![], true, data()),
                Some(&[b'x'; 1000])
            )
            .unwrap()
                == [data()]
        );
    }

    #[test]
    fn wrong_file_never_reaches_the_store() {
        let error = into_store(
            &Case::new(),
            &Server::new(vec![], true, vec![b'y'; 1 << 20]),
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("checksum"));
    }

    #[test]
    fn replaced_release_is_cleaned_up() {
        let case = Case::new();
        let old = case.folder.path().join("app/oldrelease");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("file.bin"), "old").unwrap();
        into_store(&case, &Server::new(vec![], true, data()), None).unwrap();
        assert_eq!(
            fs::read_dir(case.folder.path().join("app"))
                .unwrap()
                .count(),
            0
        );
    }
}
