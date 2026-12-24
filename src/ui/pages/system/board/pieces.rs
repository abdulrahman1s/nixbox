//! What the squares stand for, and where they are.

use std::collections::HashMap;

use gtk::{glib, gsk};

use crate::structures::{Origin, PackageTask, describe_origin};
use crate::utils::{human_size, human_size_or, thousands};

/// Bytes; where the next shade begins.
const LEVELS: [u64; 3] = [1_000_000, 10_000_000, 60_000_000];

/// Bytes; where a group begins.
const MEDIUM: u64 = LEVELS[0];
const BIG: u64 = LEVELS[1];

/// Size of a square with its gap, by how many the group has at most.
type Pitches = [(usize, f64); 3];

const BIG_PITCHES: Pitches = [(200, 22.0), (500, 16.0), (usize::MAX, 12.0)];
const MEDIUM_PITCHES: Pitches = [(400, 15.0), (1000, 12.0), (usize::MAX, 9.0)];
const SMALL_PITCHES: Pitches = [(200, 14.0), (800, 10.0), (usize::MAX, 8.0)];

/// Height of a group's title.
pub const HEADING: f64 = 24.0;

/// The room above it.
const SPACE: f64 = 14.0;

/// How green a finished download is.
pub fn shade(size: u64) -> usize {
    LEVELS.iter().filter(|limit| size >= **limit).count()
}

/// Seconds of a clock that never jumps.
pub fn clock() -> f64 {
    glib::monotonic_time() as f64 / 1e6
}

fn describe_duration(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{seconds:.0} s")
    } else {
        format!(
            "{:.0} min {:.0} s",
            (seconds / 60.0).floor(),
            seconds % 60.0
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PieceState {
    Waiting,
    Working,
    Done,
}

pub struct Piece {
    pub task: PackageTask,
    pub state: PieceState,
    pub fraction: f64,
    pub started: Option<f64>,
    pub finished: f64,
    /// How full it is drawn; follows `fraction` smoothly.
    pub liquid: f64,
    /// Known a moment after the board is shown.
    pub origin: Option<Origin>,
}

impl Piece {
    pub fn new(task: PackageTask) -> Self {
        Self {
            task,
            state: PieceState::Waiting,
            fraction: 0.0,
            started: None,
            finished: 0.0,
            liquid: 0.0,
            origin: None,
        }
    }

    /// Lines below its name.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = self.origin.as_ref().map_or_else(Vec::new, describe_origin);
        let end = if self.state == PieceState::Done {
            self.finished
        } else {
            clock()
        };
        let took = self.started.map(|started| describe_duration(end - started));
        let after = |text: String| {
            took.as_ref()
                .map_or(text.clone(), |took| format!("{text} in {took}"))
        };
        if self.task.build {
            lines.push(match self.state {
                PieceState::Waiting => "Waiting to be built here".into(),
                PieceState::Working => {
                    format!("Building here for {}", took.as_deref().unwrap_or("0 s"))
                }
                PieceState::Done => after("Built here".into()),
            });
            return lines;
        }
        let (size, host) = (self.task.size, &self.task.details.host);
        let source = if host.is_empty() {
            String::new()
        } else {
            format!(" from {host}")
        };
        lines.push(match self.state {
            PieceState::Waiting => {
                format!("{} to download{source}", human_size_or(size, "Nothing"))
            }
            PieceState::Working => format!(
                "Downloading {} of {} ({:.0}%){source}",
                human_size_or((size as f64 * self.fraction) as u64, "0 MB"),
                human_size_or(size, "0 MB"),
                self.fraction * 100.0
            ),
            PieceState::Done => after(format!("Downloaded {}{source}", human_size(size))),
        });
        if self.task.details.unpacked > 0 {
            lines.push(format!(
                "{} on the disk",
                human_size(self.task.details.unpacked)
            ));
        }
        lines
    }
}

/// Squares of one kind, row by row below a title.
pub struct Group {
    pub title: &'static str,
    pub note: &'static str,
    /// Places in the list of all pieces.
    pub pieces: Vec<usize>,
    pub pitch: f64,
    /// Bytes.
    size: u64,
    pub done: usize,
    pub top: f64,
    /// Squares in a row.
    pub across: usize,
    /// Finished drawings of rows.
    pub lines: HashMap<usize, gsk::RenderNode>,
}

impl Group {
    fn new(
        title: &'static str,
        note: &'static str,
        pitches: Pitches,
        places: Vec<usize>,
        pieces: &[Piece],
    ) -> Self {
        let fits = |(most, _): &&(usize, f64)| places.len() <= *most;
        Self {
            title,
            note,
            pitch: pitches.iter().find(fits).map_or(8.0, |(_, pitch)| *pitch),
            size: places.iter().map(|place| pieces[*place].task.size).sum(),
            pieces: places,
            done: 0,
            top: 0.0,
            across: 1,
            lines: HashMap::new(),
        }
    }

    pub fn describe_count(&self) -> String {
        let count = format!(
            "{} of {}",
            thousands(self.done as u64),
            thousands(self.pieces.len() as u64)
        );
        if self.size == 0 {
            count
        } else {
            format!("{count} · {}", human_size(self.size))
        }
    }

    pub fn rows(&self) -> usize {
        self.pieces.len().div_ceil(self.across)
    }

    /// Squares that fit next to each other.
    fn fitting(&self, width: f64) -> usize {
        (((width + self.pitch * 0.18) / self.pitch) as usize).max(1)
    }
}

/// The largest first; empty groups are left out.
pub fn group_pieces(pieces: &[Piece]) -> Vec<Group> {
    let (builds, mut loads): (Vec<usize>, Vec<usize>) =
        (0..pieces.len()).partition(|place| pieces[*place].task.build);
    let size = |place: &usize| pieces[*place].task.size;
    loads.sort_by_key(|place| std::cmp::Reverse(size(place)));
    let small = loads.split_off(loads.partition_point(|place| size(place) >= MEDIUM));
    let medium = loads.split_off(loads.partition_point(|place| size(place) >= BIG));
    let groups = [
        ("Big", "10 MB and more", BIG_PITCHES, loads),
        ("Medium", "1 to 10 MB", MEDIUM_PITCHES, medium),
        ("Small", "less than 1 MB", SMALL_PITCHES, small),
        ("Built here", "not on any server", MEDIUM_PITCHES, builds),
    ];
    groups
        .into_iter()
        .filter(|(_, _, _, places)| !places.is_empty())
        .map(|(title, note, pitches, places)| Group::new(title, note, pitches, places, pieces))
        .collect()
}

/// How high the groups are together.
pub fn measure_height(groups: &[Group], width: f64) -> f64 {
    let height = |group: &Group| {
        let rows = group.pieces.len().div_ceil(group.fitting(width));
        HEADING + rows as f64 * group.pitch + SPACE
    };
    (groups.iter().map(height).sum::<f64>() - SPACE).max(0.0)
}

/// Place the groups below each other.
pub fn arrange(groups: &mut [Group], width: f64) {
    let mut height = 0.0;
    for group in groups {
        let across = group.fitting(width);
        // Drawings of rows have the place of the row in them.
        if across != group.across || group.top != height + HEADING {
            (group.across, group.top) = (across, height + HEADING);
            group.lines.clear();
        }
        height = group.top + group.rows() as f64 * group.pitch + SPACE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structures::PackageDetails;

    fn piece(size: u64, build: bool) -> Piece {
        Piece::new(PackageTask {
            path: size.to_string(),
            name: size.to_string(),
            size,
            build,
            details: PackageDetails::default(),
        })
    }

    #[test]
    fn largest_first_in_groups() {
        let sizes = [500, 20_000_000, 1_000_000, 9_000_000, 300_000_000, 0];
        let mut pieces: Vec<Piece> = sizes.iter().map(|size| piece(*size, false)).collect();
        pieces.push(piece(0, true));
        let found: Vec<(&str, Vec<u64>)> = group_pieces(&pieces)
            .iter()
            .map(|group| {
                let sizes = group.pieces.iter().map(|place| pieces[*place].task.size);
                (group.title, sizes.collect())
            })
            .collect();
        assert_eq!(
            found,
            [
                ("Big", vec![300_000_000, 20_000_000]),
                ("Medium", vec![9_000_000, 1_000_000]),
                ("Small", vec![500, 0]),
                ("Built here", vec![0])
            ]
        );
    }

    #[test]
    fn empty_groups_are_left_out() {
        assert!(group_pieces(&[]).is_empty());
        let found = group_pieces(&[piece(5, false)]);
        assert_eq!(
            found.iter().map(|group| group.title).collect::<Vec<_>>(),
            ["Small"]
        );
    }

    #[test]
    fn the_height_is_that_of_the_arranged_groups() {
        let pieces: Vec<Piece> = (0..50).map(|size| piece(size * 400_000, false)).collect();
        let mut groups = group_pieces(&pieces);
        for width in [30.0, 480.0] {
            arrange(&mut groups, width);
            let last = groups.last().unwrap();
            let bottom = last.top + last.rows() as f64 * last.pitch;
            assert!((measure_height(&groups, width) - bottom).abs() < 1e-6);
        }
        assert_eq!(measure_height(&[], 100.0), 0.0);
    }

    #[test]
    fn what_is_said_about_a_square() {
        let mut square = piece(2_000_000, false);
        square.task.details.host = "cache.nixos.org".into();
        square.task.details.unpacked = 5_000_000;
        assert_eq!(
            square.describe(),
            [
                "2.0 MB to download from cache.nixos.org",
                "5.0 MB on the disk"
            ]
        );
        (square.state, square.fraction) = (PieceState::Working, 0.5);
        assert_eq!(
            square.describe()[0],
            "Downloading 1.0 MB of 2.0 MB (50%) from cache.nixos.org"
        );
        let mut built = piece(0, true);
        (built.state, built.started, built.finished) = (PieceState::Done, Some(10.0), 85.0);
        assert_eq!(built.describe(), ["Built here in 1 min 15 s"]);
    }
}
