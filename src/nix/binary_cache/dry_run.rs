use crate::utils::{captures, find_all, group, regex};

/// What `nix build --dry-run` says.
#[derive(Debug, Default, PartialEq)]
pub struct DryRun {
    pub builds: usize,
    /// To fetch.
    pub paths: Vec<String>,
    /// Bytes, as Nix estimates them.
    pub download: u64,
    pub unpacked: u64,
    /// To build.
    pub derivations: Vec<String>,
}

fn unit(name: &str) -> f64 {
    ["B", "KiB", "MiB", "GiB", "TiB"]
        .iter()
        .position(|unit| *unit == name)
        .map_or(1.0, |power| 1024f64.powi(power as i32))
}

pub fn parse_dry_run(text: &str) -> DryRun {
    let builds = captures(
        regex!(r"th(?:is|ese)(?: (\d+))? derivations? will be built"),
        text,
    )
    .map_or(0, |found| group(&found, 1).parse().unwrap_or(1));
    let derivations = find_all(regex!(r"(?m)^  (/nix/store/\S+\.drv)$"), text)
        .map(|found| group(&found, 1).to_owned())
        .collect();
    let fetch = regex!(
        r"th(?:is|ese)(?: \d+)? paths? will be fetched \(([\d.]+) (\w+) download, ([\d.]+) (\w+) unpacked\)"
    );
    let Some(fetch) = captures(fetch, text) else {
        return DryRun {
            builds,
            derivations,
            ..DryRun::default()
        };
    };
    let size = |number, name| {
        (group(&fetch, number).parse::<f64>().unwrap_or(0.0) * unit(group(&fetch, name))) as u64
    };
    let rest = &text[fetch.get(0).map_or(0, |all| all.end())..];
    let paths = find_all(regex!(r"(?m)^  (/nix/store/\S+)$"), rest)
        .map(|found| group(&found, 1).to_owned())
        .filter(|path| !path.ends_with(".drv"))
        .collect();
    DryRun {
        builds,
        paths,
        download: size(1, 2),
        unpacked: size(3, 4),
        derivations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run() {
        let path = |letter: &str| format!("/nix/store/{}-", letter.repeat(32));
        let text = format!(
            "evaluation warning: x\nthese 2 derivations will be built:\n  {}a.drv\n  {}b.drv\nthese 2 paths will be fetched (1.5 MiB download, 2.0 GiB unpacked):\n  {}tmux-3.8\n  {}tmux-3.8-man\n",
            path("a"),
            path("b"),
            path("c"),
            path("d")
        );
        let found = parse_dry_run(&text);
        assert_eq!(
            (
                found.builds,
                found.paths.len(),
                found.derivations.len(),
                found.download,
                found.unpacked
            ),
            (2, 2, 2, 1_572_864, 2 << 30)
        );
        assert_eq!(
            parse_dry_run("this derivation will be built:\n  /nix/store/x.drv").builds,
            1
        );
        assert_eq!(parse_dry_run(""), DryRun::default());
    }
}
