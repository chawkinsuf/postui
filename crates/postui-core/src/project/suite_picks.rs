//! `suite.toml`: what `postui suite -i` last ran with, which starts its
//! next form (spec 2026-12-20 suite last settings). It is the user's own,
//! in the local folder beside `state.toml`, but a file of its own: a postui
//! that has the project open writes `state.toml` whole from memory, so a
//! table the suite added there would be gone at the app's next save.
//!
//! Read and written from a root, as the edit flag is: nothing here opens
//! the project, and the suite's own `Project` stays read-only.

use super::*;
use serde::{Deserialize, Serialize};

/// What `suite.toml` holds: the settings of the last `suite -i` run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SuitePicks {
    /// A compare run's strictness, as `--compare` spells it; none for an
    /// ordinary run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compare: Option<String>,
    /// The space's slug; none for all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// How many requests went at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jobs: Option<usize>,
    /// A compare run's `--speed`, as the flag spells it; none for the
    /// default, and for an ordinary run (task #355).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    /// A compare run's `--details`, as the flag spells it; none for the
    /// default, and for an ordinary run (task #370).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// An ordinary run's `--columns`, as the flag spells it; none for the
    /// default, and for a compare run (task #379).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<String>,
    /// Whether an ordinary run had `--inspect` (task #376).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inspect: bool,
    /// Side A, or an ordinary run's one side.
    pub a: SuiteSide,
    /// Side B, of a compare run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b: Option<SuiteSide>,
}

/// One side of [`SuitePicks`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SuiteSide {
    /// The environment's slug; none when the project had none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// Selector to the option picked for it, in the form's row order.
    pub selections: IndexMap<String, String>,
}

impl Project {
    /// The last `suite -i` run's settings at `root`; `None` when none are
    /// kept. A file that can't be read or parsed is an error naming it.
    pub fn read_suite_picks(root: &Path) -> Result<Option<SuitePicks>, Error> {
        let disk = Disk::new(root.to_path_buf());
        let Some(text) = disk.peek(&rel(SUITE_TOML)?)? else {
            return Ok(None);
        };
        toml::from_str(&text).map(Some).map_err(|e| parse_err(SUITE_TOML)(&e))
    }

    /// Keeps `picks` at `root` as the last run's, replacing what was kept.
    pub fn write_suite_picks(root: &Path, picks: &SuitePicks) -> Result<(), Error> {
        let mut disk = Self::disk_for(root.to_path_buf());
        let text = toml::to_string(picks).expect("SuitePicks always serializes");
        disk.write(&rel(SUITE_TOML)?, &text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, read};
    use super::*;

    fn side(env: &str, picks: &[(&str, &str)]) -> SuiteSide {
        SuiteSide {
            environment: Some(env.to_string()),
            selections: picks.iter().map(|(s, o)| (s.to_string(), o.to_string())).collect(),
        }
    }

    fn compare_run() -> SuitePicks {
        SuitePicks {
            compare: Some("shape".into()),
            space: Some("auth".into()),
            jobs: Some(3),
            speed: Some("both".into()),
            details: Some("list".into()),
            columns: None,
            inspect: false,
            a: side("dev", &[("region", "east"), ("customer", "acme")]),
            b: Some(side("qa", &[("region", "west")])),
        }
    }

    /// Spec L1, L7: what a run chose is read back as written, from
    /// `.postui/suite.toml`.
    #[test]
    fn picks_round_trip_through_suite_toml() {
        let (dir, _p) = fixture();
        assert_eq!(Project::read_suite_picks(dir.path()).unwrap(), None);
        Project::write_suite_picks(dir.path(), &compare_run()).unwrap();
        assert_eq!(
            read(&dir, ".postui/suite.toml").unwrap(),
            "compare = \"shape\"\nspace = \"auth\"\njobs = 3\nspeed = \"both\"\ndetails = \"list\"\n\n\
             [a]\nenvironment = \"dev\"\n\n\
             [a.selections]\nregion = \"east\"\ncustomer = \"acme\"\n\n[b]\n\
             environment = \"qa\"\n\n[b.selections]\nregion = \"west\"\n"
        );
        assert_eq!(Project::read_suite_picks(dir.path()).unwrap(), Some(compare_run()));
        // A later run replaces it whole: an ordinary one has no `compare`,
        // no `space` for all of them, no `speed`, no side B and no
        // `details`.
        let ordinary = SuitePicks { jobs: Some(1), a: side("dev", &[]), ..SuitePicks::default() };
        Project::write_suite_picks(dir.path(), &ordinary).unwrap();
        let text = read(&dir, SUITE_TOML).unwrap();
        assert_eq!(text, "jobs = 1\n\n[a]\nenvironment = \"dev\"\n\n[a.selections]\n");
        assert_eq!(Project::read_suite_picks(dir.path()).unwrap(), Some(ordinary.clone()));
        // Task #379: its columns, when they aren't the usual ones.
        let columns = SuitePicks { columns: Some("time,url".into()), ..ordinary.clone() };
        Project::write_suite_picks(dir.path(), &columns).unwrap();
        let text = read(&dir, SUITE_TOML).unwrap();
        assert!(text.starts_with("jobs = 1\ncolumns = \"time,url\"\n\n[a]\n"), "{text}");
        assert_eq!(Project::read_suite_picks(dir.path()).unwrap(), Some(columns));
        let inspected = SuitePicks { inspect: true, ..ordinary };
        Project::write_suite_picks(dir.path(), &inspected).unwrap();
        let text = read(&dir, SUITE_TOML).unwrap();
        assert!(text.starts_with("jobs = 1\ninspect = true\n\n[a]\n"), "{text}");
        assert_eq!(Project::read_suite_picks(dir.path()).unwrap(), Some(inspected));
    }

    /// The largest `jobs` the type holds is written and read back.
    #[test]
    fn the_largest_jobs_round_trips() {
        let (dir, _p) = fixture();
        let picks = SuitePicks { jobs: Some(usize::MAX), ..SuitePicks::default() };
        Project::write_suite_picks(dir.path(), &picks).unwrap();
        assert_eq!(Project::read_suite_picks(dir.path()).unwrap(), Some(picks));
    }

    /// The write makes the local folder as any local write does, sealed
    /// from git, and touches no other file in it.
    #[test]
    fn the_first_write_makes_the_local_folder_with_its_gitignore() {
        let (dir, _p) = fixture();
        assert!(!dir.path().join(LOCAL_DIR).exists());
        Project::write_suite_picks(dir.path(), &compare_run()).unwrap();
        let ignore = read(&dir, &format!("{LOCAL_DIR}/.gitignore")).unwrap();
        assert!(ignore.lines().any(|l| l == "*"), "{ignore:?}");
        assert_eq!(read(&dir, STATE_TOML), None);
    }

    /// Spec L11: a file that doesn't parse is an error naming it, and is
    /// left as it is.
    #[test]
    fn a_broken_file_is_an_error_naming_it() {
        let (dir, _p) = fixture();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(dir.path().join(SUITE_TOML), "jobs = \"many\"\n").unwrap();
        let err = Project::read_suite_picks(dir.path()).unwrap_err();
        assert!(matches!(&err, Error::Parse { file, .. } if file == SUITE_TOML), "{err:?}");
        assert_eq!(read(&dir, SUITE_TOML).as_deref(), Some("jobs = \"many\"\n"));
    }

    /// A key this build doesn't know (a later one's, or the `brief` of a
    /// development build before #370) is passed over.
    #[test]
    fn an_unknown_key_is_passed_over() {
        let (dir, _p) = fixture();
        std::fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        std::fs::write(dir.path().join(SUITE_TOML), "later = true\nbrief = true\njobs = 2\n")
            .unwrap();
        let picks = Project::read_suite_picks(dir.path()).unwrap().unwrap();
        assert_eq!(picks, SuitePicks { jobs: Some(2), ..SuitePicks::default() });
    }
}
