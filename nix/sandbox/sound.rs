//! A playback-only socket for the session's PulseAudio or PipeWire server, for
//! a sandbox with the `audio` preset but without `microphone`. Usage:
//!
//!   sandbox-sound <listen-socket> <server-socket> <ready-fd>
//!
//! The protocol has no permissions: every client may record, and read or change
//! what other applications play. So each request is read here, and only those in
//! `ALLOWED` and `OWN` go on to the server. The sound itself passes unchanged.
//! Shared memory, which would bypass this, is turned off when a client connects.
//!
//! Writes a byte to <ready-fd> once it listens, and exits when nobody reads from
//! that pipe any more, so it never outlives the launcher.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::exit;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

// src/pulsecore/native-common.h and pstream.c of PulseAudio.
const ERROR: u32 = 0;
const REPLY: u32 = 2;
const CREATE_PLAYBACK_STREAM: u32 = 3;
const AUTH: u32 = 8;
const CONTROL: u32 = u32::MAX;
const SHARED_MEMORY: u32 = 0xff00_0000;
const LARGEST_FRAME: u32 = 16 * 1024 * 1024;
const ACCESS_DENIED: u32 = 1;

const ALLOWED: [u32; 29] = [
    CREATE_PLAYBACK_STREAM,
    4,  // DELETE_PLAYBACK_STREAM
    AUTH,
    9,  // SET_CLIENT_NAME
    10, // LOOKUP_SINK
    12, // DRAIN_PLAYBACK_STREAM
    13, // STAT
    14, // GET_PLAYBACK_LATENCY
    15, // CREATE_UPLOAD_STREAM
    16, // DELETE_UPLOAD_STREAM
    17, // FINISH_UPLOAD_STREAM
    18, // PLAY_SAMPLE
    20, // GET_SERVER_INFO
    21, // GET_SINK_INFO
    22, // GET_SINK_INFO_LIST
    33, // GET_SAMPLE_INFO
    34, // GET_SAMPLE_INFO_LIST
    35, // SUBSCRIBE
    41, // CORK_PLAYBACK_STREAM
    42, // FLUSH_PLAYBACK_STREAM
    43, // TRIGGER_PLAYBACK_STREAM
    46, // SET_PLAYBACK_STREAM_NAME
    60, // PREBUF_PLAYBACK_STREAM
    72, // SET_PLAYBACK_STREAM_BUFFER_ATTR
    74, // UPDATE_PLAYBACK_STREAM_SAMPLE_RATE
    81, // UPDATE_PLAYBACK_STREAM_PROPLIST
    82, // UPDATE_CLIENT_PROPLIST
    84, // REMOVE_PLAYBACK_STREAM_PROPLIST
    85, // REMOVE_CLIENT_PROPLIST
];

/// Allowed for the streams that the client itself has created.
const OWN: [u32; 5] = [
    29, // GET_SINK_INPUT_INFO
    37, // SET_SINK_INPUT_VOLUME
    49, // KILL_SINK_INPUT
    67, // MOVE_SINK_INPUT
    69, // SET_SINK_INPUT_MUTE
];

/// Lists that are empty instead of refused: many applications give up on sound
/// when they cannot ask for them.
const EMPTY: [u32; 6] = [
    24, // GET_SOURCE_INFO_LIST
    26, // GET_MODULE_INFO_LIST
    28, // GET_CLIENT_INFO_LIST
    30, // GET_SINK_INPUT_INFO_LIST
    32, // GET_SOURCE_OUTPUT_INFO_LIST
    89, // GET_CARD_INFO_LIST
];

#[repr(C)]
struct PollFd {
    fd: RawFd,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: std::ffi::c_ulong, timeout: i32) -> i32;
}

struct Frame {
    header: [u8; 20],
    body: Vec<u8>,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl Frame {
    /// None at the end.
    fn read(from: &mut impl Read) -> io::Result<Option<Self>> {
        let mut header = [0; 20];
        match from.read_exact(&mut header) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            result => result?,
        }
        let field = |at: usize| word(&header, at * 4).unwrap_or_default();
        let (length, channel, flags) = (field(0), field(1), field(4));
        if length == 0 || length > LARGEST_FRAME {
            return Err(invalid("a frame of an impossible size"));
        }
        if flags & SHARED_MEMORY != 0 || (channel == CONTROL && flags != 0) {
            return Err(invalid("shared memory, which was turned off"));
        }
        let mut body = Vec::new();
        from.take(length.into()).read_to_end(&mut body)?;
        if body.len() != length as usize {
            return Ok(None);
        }
        Ok(Some(Self { header, body }))
    }

    fn control(words: &[u32]) -> Self {
        let mut body = Vec::new();
        for word in words {
            body.push(b'L');
            body.extend(word.to_be_bytes());
        }
        let mut header = [0; 20];
        header[..4].copy_from_slice(&(body.len() as u32).to_be_bytes());
        header[4..8].copy_from_slice(&CONTROL.to_be_bytes());
        Self { header, body }
    }

    fn write(&self, to: &mut impl Write) -> io::Result<()> {
        to.write_all(&[&self.header[..], &self.body].concat())
    }

    fn is_control(&self) -> bool {
        self.header[4..8] == CONTROL.to_be_bytes()
    }

    /// The number at a position, when everything before it is one too. The first
    /// two are the command and its tag.
    fn number(&self, position: usize) -> Option<u32> {
        let at = position * 5;
        (self.body.get(at) == Some(&b'L')).then(|| word(&self.body, at + 1))?
    }
}

/// Which streams belong to the client.
#[derive(Default)]
struct Streams {
    /// Requests without an answer, and whether they create a stream.
    waiting: HashMap<u32, bool>,
    own: HashSet<u32>,
}

enum Verdict {
    Pass,
    Answer(Frame),
}

impl Streams {
    fn judge(&mut self, frame: &mut Frame) -> io::Result<Verdict> {
        if !frame.is_control() {
            return Ok(Verdict::Pass);
        }
        let (Some(command), Some(tag)) = (frame.number(0), frame.number(1)) else {
            return Err(invalid("a request that cannot be read"));
        };
        if EMPTY.contains(&command) {
            return Ok(Verdict::Answer(Frame::control(&[REPLY, tag])));
        }
        let own = || frame.number(2).is_some_and(|index| self.own.contains(&index));
        if !ALLOWED.contains(&command) && !(OWN.contains(&command) && own()) {
            return Ok(Verdict::Answer(Frame::control(&[ERROR, tag, ACCESS_DENIED])));
        }
        if command == AUTH {
            // The upper half of the version offers shared memory.
            if frame.number(2).is_none() {
                return Err(invalid("a greeting that cannot be read"));
            }
            frame.body[11..13].fill(0);
        }
        // Two requests with one tag could pass off another stream as their own.
        if self.waiting.insert(tag, command == CREATE_PLAYBACK_STREAM).is_some() {
            return Err(invalid("two requests with one tag"));
        }
        Ok(Verdict::Pass)
    }

    fn note_answer(&mut self, frame: &Frame) {
        let (Some(command @ (ERROR | REPLY)), Some(tag)) = (frame.number(0), frame.number(1)) else {
            return;
        };
        if self.waiting.remove(&tag) == Some(true) && command == REPLY {
            // The channel comes first, then the index that others know it by.
            self.own.extend(frame.number(3));
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn serve(client: UnixStream, server: UnixStream) -> io::Result<()> {
    let streams = Arc::new(Mutex::new(Streams::default()));
    // Answers of the server and those given here must not mix.
    let answers = Arc::new(Mutex::new(client.try_clone()?));

    let (mut from, to, known) = (server.try_clone()?, answers.clone(), streams.clone());
    let back = thread::spawn(move || -> io::Result<()> {
        let result = (|| {
            while let Some(frame) = Frame::read(&mut from)? {
                if frame.is_control() {
                    lock(&known).note_answer(&frame);
                }
                frame.write(&mut *lock(&to))?;
            }
            Ok(())
        })();
        let _ = from.shutdown(Shutdown::Both);
        let _ = lock(&to).shutdown(Shutdown::Both);
        result
    });

    let (mut from, mut to) = (client, server);
    let result = (|| {
        while let Some(mut frame) = Frame::read(&mut from)? {
            let verdict = lock(&streams).judge(&mut frame)?;
            match verdict {
                Verdict::Pass => frame.write(&mut to)?,
                Verdict::Answer(answer) => answer.write(&mut *lock(&answers))?,
            }
        }
        Ok(())
    })();
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
    let _ = back.join();
    result
}

fn run() -> io::Result<()> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [listen, server, ready] = &arguments[..] else {
        return Err(invalid("usage: sandbox-sound <listen> <server> <ready-fd>"));
    };
    let ready: RawFd = ready.parse().map_err(|_| invalid("<ready-fd> is a number"))?;
    let listener = UnixListener::bind(listen)?;
    // SAFETY: the launcher opened it for this program, and nothing else uses it.
    let mut ready = unsafe { File::from_raw_fd(ready) };
    ready.write_all(b"\n")?;

    let server = server.clone();
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            // Connected anew every time: the server may have been restarted.
            let Ok(server) = UnixStream::connect(&server) else { continue };
            let _ = thread::Builder::new().spawn(|| {
                if let Err(error) = serve(client, server) {
                    if error.kind() == io::ErrorKind::InvalidData {
                        eprintln!("sandbox-sound: closed a connection: {error}");
                    }
                }
            });
        }
    });

    let mut pipe = PollFd { fd: ready.as_raw_fd(), events: 0, revents: 0 };
    loop {
        // SAFETY: one valid entry. Without events it waits for the end only.
        let count = unsafe { poll(&mut pipe, 1, -1) };
        if count < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Ok(());
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("sandbox-sound: {error}");
        exit(1);
    }
    exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the server gets, or the numbers of the answer given here.
    fn ask(streams: &mut Streams, words: &[u32]) -> Result<(), Vec<u32>> {
        match streams.judge(&mut Frame::control(words)).unwrap() {
            Verdict::Pass => Ok(()),
            Verdict::Answer(answer) => Err((0..).map_while(|at| answer.number(at)).collect()),
        }
    }

    #[test]
    fn only_own_streams() {
        let mut streams = Streams::default();
        let set_mute = 69;
        assert_eq!(ask(&mut streams, &[set_mute, 1, 70]), Err(vec![ERROR, 1, ACCESS_DENIED]));
        assert_eq!(ask(&mut streams, &[CREATE_PLAYBACK_STREAM, 2]), Ok(()));
        // The answer to something else names a stream as well.
        assert_eq!(ask(&mut streams, &[21, 3]), Ok(()));
        streams.note_answer(&Frame::control(&[REPLY, 3, 0, 71]));
        streams.note_answer(&Frame::control(&[REPLY, 2, 0, 70]));
        assert_eq!(ask(&mut streams, &[set_mute, 4, 70]), Ok(()));
        assert_eq!(ask(&mut streams, &[set_mute, 5, 71]), Err(vec![ERROR, 5, ACCESS_DENIED]));
    }

    #[test]
    fn one_request_for_each_tag() {
        let mut streams = Streams::default();
        assert_eq!(ask(&mut streams, &[CREATE_PLAYBACK_STREAM, 1]), Ok(()));
        assert!(streams.judge(&mut Frame::control(&[21, 1])).is_err());
    }

    #[test]
    fn no_shared_memory() {
        let mut hello = Frame::control(&[AUTH, 0, 0xc000_0023]);
        assert!(Streams::default().judge(&mut hello).is_ok());
        assert_eq!(hello.number(2), Some(0x23));
        let mut bytes = Vec::new();
        hello.write(&mut bytes).unwrap();
        assert!(Frame::read(&mut &bytes[..]).unwrap().is_some());
        bytes[16] = 0x80;
        assert!(Frame::read(&mut &bytes[..]).is_err());
    }

    #[test]
    fn no_recording() {
        let mut streams = Streams::default();
        for command in [5, 11, 23, 51, 58, 103] {
            assert_eq!(ask(&mut streams, &[command, 9]), Err(vec![ERROR, 9, ACCESS_DENIED]));
        }
        assert_eq!(ask(&mut streams, &[24, 9]), Err(vec![REPLY, 9]));
    }
}
