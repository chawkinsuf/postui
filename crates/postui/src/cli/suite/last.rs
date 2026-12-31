//! What `-i` starts from, and what it keeps for the next time (spec
//! 2026-12-20 suite last settings): each of the form's rows starts at what
//! the command line typed for it, else at the last `-i` run's value, else
//! at the default it had before. Both functions are pure; `picker` reads
//! and writes the file.

use super::Columns;
use super::compare::{CompareOpts, DETAILS_LIMIT, Details, Speed};
use super::picker::Catalog;
use crate::cli::run::RunOpts;
use postui_core::compare::Strictness;
use postui_core::project::{SuitePicks, SuiteSide};

/// Which of the settings that come to the form already defaulted the
/// command line named itself. The others say so by being `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Typed {
    /// `--jobs`.
    pub jobs: bool,
    /// `--compare`.
    pub compare: bool,
    /// `--speed` (task #355).
    pub speed: bool,
    /// `--details` (task #370).
    pub details: bool,
    /// `--columns` (task #379), when typed.
    pub columns: Option<Columns>,
    /// Whether `--inspect` was typed (task #376); none when the run can't
    /// have it, as with `--plain`.
    pub inspect: Option<bool>,
    /// `--error-lines`.
    pub error_lines: bool,
}

impl Typed {
    /// Whether an option was typed that a compare run refuses.
    fn one_side(&self) -> bool {
        self.columns.is_some() || self.inspect == Some(true) || self.error_lines
    }
}

/// The command line the form starts from: what [`start`] makes of the one
/// typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Start {
    pub space: Option<String>,
    pub opts: RunOpts,
    pub compare: Option<CompareOpts>,
    pub jobs: usize,
    pub columns: Columns,
    /// Whether the Inspect row is on; none when there is to be none.
    pub inspect: Option<bool>,
}

/// The command line `space`, `opts`, `compare` and `jobs` with the `last`
/// run's settings under it (L3): a setting it typed stays, and one it
/// didn't is the last run's. A remembered environment or space that
/// `catalog` no longer has is left out (L9). The remembered selector picks
/// go before the typed `--select`s: for each selector the form reads the
/// last of them whose option the side's environment has, so a typed one
/// wins where it fits and one whose option is gone is passed over.
pub(super) fn start(
    last: Option<&SuitePicks>,
    typed: Typed,
    catalog: &Catalog,
    space: Option<&str>,
    opts: &RunOpts,
    compare: Option<&CompareOpts>,
    jobs: usize,
) -> Start {
    let space = space.map(str::to_string);
    let Some(last) = last else {
        let (opts, compare) = (opts.clone(), compare.cloned());
        let (columns, inspect) = (typed.columns.unwrap_or_default(), typed.inspect);
        return Start { space, opts, compare, jobs, columns, inspect };
    };
    let last_columns = || last.columns.as_deref().and_then(Columns::parse);
    let env = |side: &SuiteSide| {
        side.environment.clone().filter(|slug| catalog.envs.iter().any(|e| e.slug == *slug))
    };
    let selects = |side: &SuiteSide, typed: &[(String, String)]| -> Vec<(String, String)> {
        let kept = side.selections.iter().map(|(s, o)| (s.clone(), o.clone()));
        kept.chain(typed.iter().cloned()).collect()
    };
    let a = RunOpts {
        env: opts.env.clone().or_else(|| env(&last.a)),
        selects: selects(&last.a, &opts.selects),
        ..opts.clone()
    };
    // An option a compare run refuses is typed for an ordinary run: the last
    // run's Compare would drop it with no word (#379).
    let last_strictness = last.compare.as_deref().and_then(Strictness::parse);
    let last_strictness = last_strictness.filter(|_| !typed.one_side());
    // A strictness that can't have the `--details` typed isn't taken from the
    // last run (#370, D14).
    let can_have =
        |c: &CompareOpts, s: Strictness| !typed.details || c.details.with(s) == c.details;
    let strictness = match compare {
        Some(c) if typed.compare => Some(c.strictness),
        Some(c) => Some(last_strictness.filter(|s| can_have(c, *s)).unwrap_or(c.strictness)),
        None => last_strictness,
    };
    // The last run's side B, if it was a compare run. Without one, side B
    // starts as side A, as turning Compare on in the form copies it (L10).
    let last_b = last.b.as_ref().filter(|_| last_strictness.is_some());
    let typed_b = compare.map_or(opts, |c| &c.b);
    let b = RunOpts {
        env: match compare.filter(|c| c.against.is_some()) {
            Some(c) => c.b.env.clone(),
            None => last_b.and_then(env).or_else(|| a.env.clone()),
        },
        selects: selects(last_b.unwrap_or(&last.a), &typed_b.selects),
        ..typed_b.clone()
    };
    let compare = strictness.map(|strictness| CompareOpts {
        strictness,
        b,
        one_side_vars: compare.map(|c| c.one_side_vars.clone()).unwrap_or_default(),
        against: compare.and_then(|c| c.against.clone()),
        selects_b: compare.map(|c| c.selects_b.clone()).unwrap_or_default(),
        // The Speed row (task #355): what `--speed` typed, else the last
        // run's, else the default. A word that is none of `--speed`'s is
        // left out (L9).
        speed: match compare {
            Some(c) if typed.speed => c.speed,
            _ => last.speed.as_deref().and_then(Speed::parse).unwrap_or_default(),
        },
        // The Details row (task #370), as Speed's, but no `diff` in `shape`.
        details: match compare {
            Some(c) if typed.details => c.details,
            _ => last.details.as_deref().and_then(Details::parse).unwrap_or_default(),
        }
        .with(strictness),
        // Only what was typed: no run keeps it.
        details_limit: compare.map_or(DETAILS_LIMIT, |c| c.details_limit),
    });
    Start {
        space: space.or_else(|| {
            last.space.clone().filter(|slug| catalog.spaces.iter().any(|(s, _)| s == slug))
        }),
        opts: a,
        compare,
        jobs: if typed.jobs { jobs } else { last.jobs.filter(|n| *n >= 1).unwrap_or(jobs) },
        columns: typed.columns.or_else(last_columns).unwrap_or_default(),
        inspect: typed.inspect.map(|typed| typed || last.inspect),
    }
}

/// What a run with these settings keeps for the next `-i` (L4): no
/// `--var`s.
pub(super) fn remembered(
    space: Option<&str>,
    opts: &RunOpts,
    jobs: usize,
    compare: Option<&CompareOpts>,
    columns: Columns,
    inspect: bool,
) -> SuitePicks {
    let side = |run: &RunOpts| SuiteSide {
        environment: run.env.clone(),
        selections: run.selects.iter().cloned().collect(),
    };
    SuitePicks {
        compare: compare.map(|c| c.strictness.as_str().to_string()),
        space: space.map(str::to_string),
        jobs: Some(jobs),
        // Only off the default, so the file of a run that left it is as
        // before task #355.
        speed: compare
            .map(|c| c.speed)
            .filter(|s| *s != Speed::default())
            .map(|s| s.as_str().into()),
        details: compare
            .map(|c| c.details)
            .filter(|d| *d != Details::default())
            .map(|d| d.as_str().into()),
        columns: (compare.is_none() && columns != Columns::default()).then(|| columns.to_string()),
        inspect,
        a: side(opts),
        b: compare.map(|c| side(&c.b)),
    }
}

#[cfg(test)]
mod tests {
    use super::super::picker::EnvChoices;
    use super::*;
    use std::time::Duration;

    /// Environments v1, v2 and qa; spaces main and admin.
    fn catalog() -> Catalog {
        let env = |slug: &str| EnvChoices {
            slug: slug.into(),
            name: slug.to_uppercase(),
            selectors: Vec::new(),
        };
        Catalog {
            project: "my-api".into(),
            envs: vec![env("v1"), env("v2"), env("qa")],
            shared: Vec::new(),
            spaces: vec![("main".into(), "main".into()), ("admin".into(), "Admin".into())],
            counts: vec![1, 1],
            active_env: Some(0),
        }
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    fn opts(env: Option<&str>, selects: &[(&str, &str)]) -> RunOpts {
        RunOpts {
            env: env.map(str::to_string),
            selects: pairs(selects),
            vars: pairs(&[("token", "t")]),
            show_secrets: false,
            timeout: Some(Duration::from_secs(30)),
        }
    }

    fn side(env: &str, picks: &[(&str, &str)]) -> SuiteSide {
        SuiteSide {
            environment: Some(env.to_string()),
            selections: pairs(picks).into_iter().collect(),
        }
    }

    /// The last run: an ordinary one in v2, space admin, 4 at once.
    fn ordinary() -> SuitePicks {
        SuitePicks {
            compare: None,
            space: Some("admin".into()),
            jobs: Some(4),
            speed: None,
            details: None,
            columns: None,
            inspect: false,
            a: side("v2", &[("region", "west"), ("customer", "acme")]),
            b: None,
        }
    }

    /// The last run: v1 against v2 by shape, all spaces, 3 at once, its
    /// Details row at `none`.
    fn compared() -> SuitePicks {
        SuitePicks {
            compare: Some("shape".into()),
            space: None,
            jobs: Some(3),
            speed: None,
            details: Some("none".into()),
            columns: None,
            inspect: false,
            a: side("v1", &[("region", "east")]),
            b: Some(side("v2", &[("region", "west")])),
        }
    }

    /// What `sides` makes of `--against`/`--compare`/`--select-b` over
    /// side A's `a`.
    fn typed_compare(
        a: &RunOpts,
        strictness: Strictness,
        against: Option<&str>,
        selects_b: &[(&str, &str)],
    ) -> CompareOpts {
        let mut b = a.clone();
        b.env = against.map(str::to_string).or(a.env.clone());
        b.selects.extend(pairs(selects_b));
        CompareOpts {
            strictness,
            b,
            one_side_vars: Vec::new(),
            against: against.map(str::to_string),
            selects_b: pairs(selects_b),
            speed: Default::default(),
            details: Default::default(),
            details_limit: DETAILS_LIMIT,
        }
    }

    fn none() -> Typed {
        Typed::default()
    }

    /// With nothing remembered the form starts from the command line, as
    /// before.
    #[test]
    fn nothing_remembered_is_the_command_line() {
        let a = opts(Some("qa"), &[("region", "north")]);
        let c = typed_compare(&a, Strictness::Exact, Some("v2"), &[]);
        let got = start(None, none(), &catalog(), Some("main"), &a, Some(&c), 2);
        let want = Start {
            space: Some("main".into()),
            opts: a.clone(),
            compare: Some(c.clone()),
            jobs: 2,
            columns: Columns::default(),
            inspect: None,
        };
        assert_eq!(got, want);
        let bare = start(None, none(), &catalog(), None, &opts(None, &[]), None, 1);
        let (opts, columns) = (opts(None, &[]), Columns::default());
        let want = Start { space: None, opts, compare: None, jobs: 1, columns, inspect: None };
        assert_eq!(bare, want);
    }

    /// Task #379: the Columns row is what `--columns` typed, else the last
    /// run's; a list with a word that is no column is left out (L9). A run
    /// keeps it off the default only, and a compare run never.
    #[test]
    fn the_columns_row_is_typed_else_the_last_runs() {
        let a = opts(None, &[]);
        let usual = Columns::default();
        let columns = |last: Option<&SuitePicks>, typed: Option<Columns>| {
            let typed = Typed { columns: typed, ..none() };
            start(last, typed, &catalog(), None, &a, None, 1).columns
        };
        let all = SuitePicks { columns: Some("all".into()), ..ordinary() };
        assert_eq!(columns(None, None), usual);
        assert_eq!(columns(None, Some(Columns::ALL)), Columns::ALL);
        assert_eq!(columns(Some(&all), None), Columns::ALL);
        assert_eq!(columns(Some(&all), Some(usual)), usual);
        assert_eq!(columns(Some(&ordinary()), Some(Columns::ALL)), Columns::ALL);
        let odd = SuitePicks { columns: Some("url,host".into()), ..ordinary() };
        assert_eq!(columns(Some(&odd), None), usual);

        let kept = |compare: Option<&CompareOpts>, columns: Columns| {
            remembered(None, &a, 1, compare, columns, false).columns
        };
        assert_eq!(kept(None, usual), None);
        assert_eq!(kept(None, Columns::ALL).as_deref(), Some("all"));
        let compare = typed_compare(&a, Strictness::Exact, Some("v2"), &[]);
        assert_eq!(kept(Some(&compare), Columns::ALL), None);
    }

    /// Triage spec I11: the Inspect row is on when `--inspect` is typed or the
    /// last run had it. Typed, the last run's compare doesn't make this one a
    /// compare run, which couldn't have it. With `--plain` there is no row.
    #[test]
    fn the_inspect_row_is_typed_or_the_last_runs() {
        let a = opts(None, &[]);
        let inspect = |last: Option<&SuitePicks>, typed: Option<bool>| {
            let typed = Typed { inspect: typed, ..none() };
            let got = start(last, typed, &catalog(), None, &a, None, 1);
            (got.inspect, got.compare.is_some())
        };
        let inspected = SuitePicks { inspect: true, ..ordinary() };
        assert_eq!(inspect(None, Some(true)), (Some(true), false));
        assert_eq!(inspect(None, Some(false)), (Some(false), false));
        assert_eq!(inspect(Some(&inspected), Some(false)), (Some(true), false));
        assert_eq!(inspect(Some(&inspected), None), (None, false));
        assert_eq!(inspect(Some(&ordinary()), Some(true)), (Some(true), false));
        assert_eq!(inspect(Some(&ordinary()), Some(false)), (Some(false), false));
        assert_eq!(inspect(Some(&compared()), Some(true)), (Some(true), false));
        assert_eq!(inspect(Some(&compared()), Some(false)), (Some(false), true));
        let columns = Columns::default();
        let kept = remembered(Some("admin"), &ordinary_opts(), 4, None, columns, true);
        assert_eq!(kept, inspected);
    }

    /// L2, #379: an option a compare run refuses, typed after a compare run,
    /// starts the form with Compare off, so what is typed isn't lost.
    #[test]
    fn an_option_compare_refuses_turns_the_last_runs_compare_off() {
        let a = opts(None, &[]);
        for typed in [
            Typed { columns: Some(Columns::ALL), ..none() },
            Typed { columns: Some(Columns::default()), ..none() },
            Typed { inspect: Some(true), ..none() },
            Typed { error_lines: true, ..none() },
        ] {
            let got = start(Some(&compared()), typed, &catalog(), None, &a, None, 1);
            assert_eq!(got.compare, None, "{typed:?}");
            assert_eq!(got.columns, typed.columns.unwrap_or_default());
            // The rest is still the last run's.
            assert_eq!((got.jobs, got.opts.env.as_deref()), (3, Some("v1")));
        }
    }

    /// The options of [`ordinary`].
    fn ordinary_opts() -> RunOpts {
        opts(Some("v2"), &[("region", "west"), ("customer", "acme")])
    }

    /// L1: every row from the last run, an ordinary one. The `--var`s are
    /// the command line's.
    #[test]
    fn an_ordinary_run_is_remembered() {
        let got = start(Some(&ordinary()), none(), &catalog(), None, &opts(None, &[]), None, 1);
        assert_eq!(got.space.as_deref(), Some("admin"));
        assert_eq!(got.jobs, 4);
        assert_eq!(got.compare, None);
        assert_eq!(got.opts.env.as_deref(), Some("v2"));
        assert_eq!(got.opts.selects, pairs(&[("region", "west"), ("customer", "acme")]));
        assert_eq!(got.opts.vars, pairs(&[("token", "t")]));
    }

    /// L1: a compare run remembered starts the form as one, with no compare
    /// flag typed: its strictness, side B's environment and picks, and its
    /// Details row. Nothing is `--against` or `--select-b`'s: those are
    /// only what was typed.
    #[test]
    fn a_compare_run_is_remembered() {
        let typed = opts(None, &[]);
        let got = start(Some(&compared()), none(), &catalog(), None, &typed, None, 1);
        assert_eq!((got.space.as_deref(), got.jobs), (None, 3));
        assert_eq!(got.opts.env.as_deref(), Some("v1"));
        assert_eq!(got.opts.selects, pairs(&[("region", "east")]));
        let c = got.compare.unwrap();
        assert_eq!((c.strictness, c.details), (Strictness::Shape, Details::None));
        assert_eq!(c.b.env.as_deref(), Some("v2"));
        assert_eq!(c.b.selects, pairs(&[("region", "west")]));
        assert_eq!(c.b.vars, typed.vars);
        assert_eq!((c.against, c.selects_b, c.one_side_vars), (None, Vec::new(), Vec::new()));
    }

    /// L2: what the command line typed wins, row by row; the rows it didn't
    /// name are the last run's.
    #[test]
    fn a_typed_flag_wins_over_the_last_run() {
        let last = ordinary();
        let c = catalog();
        // `--space main`.
        let got = start(Some(&last), none(), &c, Some("main"), &opts(None, &[]), None, 1);
        assert_eq!((got.space.as_deref(), got.jobs), (Some("main"), 4));
        assert_eq!(got.opts.env.as_deref(), Some("v2"));
        // `--env qa`.
        let got = start(Some(&last), none(), &c, None, &opts(Some("qa"), &[]), None, 1);
        assert_eq!((got.space.as_deref(), got.opts.env.as_deref()), (Some("admin"), Some("qa")));
        // `--select region=north`: after the remembered picks, so it is the
        // one the form reads; customer is still the last run's.
        let typed = opts(None, &[("region", "north")]);
        let got = start(Some(&last), none(), &c, None, &typed, None, 1);
        assert_eq!(
            got.opts.selects,
            pairs(&[("region", "west"), ("customer", "acme"), ("region", "north")])
        );
        // `--jobs 1`, which is also the default: typed, so it stays.
        let jobs = Typed { jobs: true, ..none() };
        assert_eq!(start(Some(&last), jobs, &c, None, &opts(None, &[]), None, 1).jobs, 1);
        assert_eq!(start(Some(&last), none(), &c, None, &opts(None, &[]), None, 1).jobs, 4);
    }

    /// L2, L3: a compare run's flags over a remembered compare run.
    #[test]
    fn typed_compare_flags_win_over_the_last_compare_run() {
        let last = compared();
        let cat = catalog();
        let a = opts(None, &[]);
        let run = |typed: Typed, c: &CompareOpts| {
            start(Some(&last), typed, &cat, None, &a, Some(c), 1).compare.unwrap()
        };
        // `--compare exact`, also the default: typed, so it stays. Side B's
        // environment was not typed: the last run's.
        let exact = typed_compare(&a, Strictness::Exact, None, &[]);
        let got = run(Typed { compare: true, ..none() }, &exact);
        assert_eq!((got.strictness, got.b.env.as_deref()), (Strictness::Exact, Some("v2")));
        // `--against qa` alone: side B there, the strictness the last
        // run's.
        let against = typed_compare(&a, Strictness::Exact, Some("qa"), &[]);
        let got = run(none(), &against);
        assert_eq!((got.strictness, got.b.env.as_deref()), (Strictness::Shape, Some("qa")));
        assert_eq!(got.against.as_deref(), Some("qa"));
        // `--compare exact --select-b region=north`: after side B's
        // remembered pick, and still the form's `--select-b`.
        let select_b = typed_compare(&a, Strictness::Exact, None, &[("region", "north")]);
        let got = run(Typed { compare: true, ..none() }, &select_b);
        assert_eq!(got.b.selects, pairs(&[("region", "west"), ("region", "north")]));
        assert_eq!(got.selects_b, pairs(&[("region", "north")]));
        // `--env qa --compare exact`: side A's environment is typed, side
        // B's is not, so it is the last run's.
        let qa = opts(Some("qa"), &[]);
        let c = typed_compare(&qa, Strictness::Exact, None, &[]);
        let typed = Typed { compare: true, ..none() };
        let got = start(Some(&last), typed, &cat, None, &qa, Some(&c), 1);
        assert_eq!(got.opts.env.as_deref(), Some("qa"));
        assert_eq!(got.compare.unwrap().b.env.as_deref(), Some("v2"));
    }

    /// L2, L3, #370 (D14): the Details row. A typed `--details` wins, the
    /// default's word too; with none typed it is the last run's, and an
    /// ordinary last run, or a word that is none of `--details`'s, leaves
    /// it at `summary`.
    #[test]
    fn the_details_row_is_typed_else_the_last_runs() {
        let a = opts(None, &[]);
        let cat = catalog();
        let details = |last: &SuitePicks, typed: Typed, c: Option<&CompareOpts>| {
            start(Some(last), typed, &cat, None, &a, c, 1).compare.unwrap().details
        };
        let against = typed_compare(&a, Strictness::Exact, Some("qa"), &[]);
        let alone = CompareOpts { details: Details::None, ..against.clone() };
        let typed = Typed { details: true, ..none() };
        let summary = SuitePicks { details: None, ..compared() };
        assert_eq!(details(&summary, typed, Some(&alone)), Details::None);
        assert_eq!(details(&summary, none(), Some(&against)), Details::Summary);
        assert_eq!(details(&compared(), none(), Some(&against)), Details::None);
        assert_eq!(details(&compared(), none(), None), Details::None);
        assert_eq!(details(&compared(), typed, Some(&against)), Details::Summary);
        assert_eq!(details(&ordinary(), none(), Some(&against)), Details::Summary);
        assert_eq!(details(&ordinary(), typed, Some(&alone)), Details::None);
        let odd = SuitePicks { details: Some("hidden".into()), ..compared() };
        assert_eq!(details(&odd, none(), None), Details::Summary);
        let list = SuitePicks { details: Some("list".into()), ..compared() };
        assert_eq!(details(&list, none(), None), Details::List);
    }

    /// L2, #370 (D14): `shape` has no `diff`. Of the two, the one typed
    /// stays; with both the last run's, or `shape` typed, it is a list.
    #[test]
    fn a_typed_diff_or_strictness_wins_over_the_last_runs() {
        let a = opts(None, &[]);
        let rows = |last: &SuitePicks, typed: Typed, c: Option<&CompareOpts>| {
            let c = start(Some(last), typed, &catalog(), None, &a, c, 1).compare.unwrap();
            (c.strictness, c.details, c.b.env)
        };
        let v2 = || Some("v2".to_string());
        let shape = SuitePicks { details: Some("diff".into()), ..compared() };
        let exact = SuitePicks { compare: Some("exact".into()), ..shape.clone() };
        assert_eq!(rows(&exact, none(), None), (Strictness::Exact, Details::Diff, v2()));
        assert_eq!(rows(&shape, none(), None), (Strictness::Shape, Details::List, v2()));
        // `--compare shape`.
        let c = typed_compare(&a, Strictness::Shape, None, &[]);
        let typed = Typed { compare: true, ..none() };
        assert_eq!(rows(&exact, typed, Some(&c)), (Strictness::Shape, Details::List, v2()));
        // `--against v2 --details …`: only `diff` can't go with `shape`.
        let typed = Typed { details: true, ..none() };
        for (details, strictness) in [
            (Details::None, Strictness::Shape),
            (Details::Summary, Strictness::Shape),
            (Details::List, Strictness::Shape),
            (Details::Diff, Strictness::Exact),
        ] {
            let against = typed_compare(&a, Strictness::Exact, Some("v2"), &[]);
            let c = CompareOpts { details, ..against };
            assert_eq!(rows(&compared(), typed, Some(&c)), (strictness, details, v2()));
        }
    }

    /// #370 (D14): `--details-limit` is what was typed, and never kept.
    #[test]
    fn the_details_limit_is_only_what_was_typed() {
        let a = opts(None, &[]);
        let limit = |last: Option<&SuitePicks>, c: Option<&CompareOpts>| {
            start(last, none(), &catalog(), None, &a, c, 1).compare.unwrap().details_limit
        };
        let typed = CompareOpts {
            details_limit: 7,
            ..typed_compare(&a, Strictness::Exact, Some("qa"), &[])
        };
        assert_eq!(limit(Some(&compared()), Some(&typed)), 7);
        assert_eq!(limit(Some(&compared()), None), DETAILS_LIMIT);
        assert_eq!(limit(None, Some(&typed)), 7);
        let kept = remembered(None, &a, 1, Some(&typed), Columns::default(), false);
        let kept = toml::to_string(&kept).unwrap();
        assert!(!kept.contains("limit"), "{kept}");
    }

    /// L3, L10: a compare flag typed after an ordinary run. `--against`
    /// alone is `exact`; side B starts as side A: its remembered picks,
    /// and without `--against` its environment.
    #[test]
    fn a_compare_flag_after_an_ordinary_run_starts_side_b_as_side_a() {
        let last = ordinary();
        let a = opts(None, &[]);
        let against = typed_compare(&a, Strictness::Exact, Some("qa"), &[]);
        let got = start(Some(&last), none(), &catalog(), None, &a, Some(&against), 1);
        let c = got.compare.unwrap();
        assert_eq!((c.strictness, c.b.env.as_deref()), (Strictness::Exact, Some("qa")));
        assert_eq!(c.b.selects, pairs(&[("region", "west"), ("customer", "acme")]));
        let shape = typed_compare(&a, Strictness::Shape, None, &[]);
        let typed = Typed { compare: true, ..none() };
        let got = start(Some(&last), typed, &catalog(), None, &a, Some(&shape), 1);
        let c = got.compare.unwrap();
        assert_eq!((c.strictness, c.b.env.as_deref()), (Strictness::Shape, Some("v2")));
        assert_eq!(got.opts.env.as_deref(), Some("v2"));
    }

    /// L9: a remembered value the project no longer has is left out, each
    /// on its own: the environments, the space, a `jobs` of 0 and a
    /// strictness that is no word of `--compare`'s.
    #[test]
    fn a_remembered_value_the_project_lacks_is_left_out() {
        let mut last = compared();
        last.a.environment = Some("gone".into());
        last.space = Some("nope".into());
        last.jobs = Some(0);
        let got = start(Some(&last), none(), &catalog(), None, &opts(None, &[]), None, 2);
        assert_eq!((got.space, got.jobs, got.opts.env), (None, 2, None));
        // Side B's is still there; side A's picks are kept for the form to
        // pass over or use.
        let c = got.compare.unwrap();
        assert_eq!(c.b.env.as_deref(), Some("v2"));
        assert_eq!(got.opts.selects, pairs(&[("region", "east")]));
        // Side B's environment gone: it follows side A's.
        let mut last = compared();
        last.b.as_mut().unwrap().environment = Some("gone".into());
        let got = start(Some(&last), none(), &catalog(), None, &opts(None, &[]), None, 1);
        assert_eq!(got.compare.unwrap().b.env.as_deref(), Some("v1"));
        // Not a strictness: an ordinary run, and its side B is not read.
        let mut last = compared();
        last.compare = Some("loose".into());
        let got = start(Some(&last), none(), &catalog(), None, &opts(None, &[]), None, 1);
        assert_eq!(got.compare, None);
    }

    /// L4: what a run keeps: the space, how many at once, each side's
    /// environment and picks, and a compare run's strictness and Details
    /// row; never a `--var`.
    #[test]
    fn a_run_keeps_its_settings_and_no_vars() {
        let usual = Columns::default();
        assert_eq!(remembered(Some("admin"), &ordinary_opts(), 4, None, usual, false), ordinary());
        let a = opts(Some("v1"), &[("region", "east")]);
        let mut c = typed_compare(&a, Strictness::Shape, Some("v2"), &[]);
        c.b.selects = pairs(&[("region", "west")]);
        c.one_side_vars = vec!["token".into()];
        c.details = Details::None;
        let kept = remembered(None, &a, 3, Some(&c), usual, false);
        assert_eq!(kept, compared());
        c.details = Details::Summary;
        assert_eq!(remembered(None, &a, 3, Some(&c), usual, false).details, None);
        let text = toml::to_string(&kept).unwrap();
        assert!(!text.contains("token"), "{text}");
    }

    /// L1, L2, L9: the Speed row (task #355). A typed `--speed` wins; else
    /// the last run's; else, or for a word that is none of `--speed`'s,
    /// the default.
    #[test]
    fn the_speed_row_starts_from_the_last_run() {
        let cat = catalog();
        let a = opts(None, &[]);
        let against = typed_compare(&a, Strictness::Exact, Some("qa"), &[]);
        let speed = |last: &SuitePicks, typed: Typed, c: Option<&CompareOpts>| {
            start(Some(last), typed, &cat, None, &a, c, 1).compare.unwrap().speed
        };
        let diff = SuitePicks { speed: Some("diff".into()), ..compared() };
        assert_eq!(speed(&diff, none(), None), Speed::Diff);
        assert_eq!(speed(&diff, none(), Some(&against)), Speed::Diff);
        // `--speed factor`, also the default: typed, so it stays.
        let factor = CompareOpts { speed: Speed::Factor, ..against.clone() };
        let typed = Typed { speed: true, ..none() };
        assert_eq!(speed(&diff, typed, Some(&factor)), Speed::Factor);
        assert_eq!(speed(&compared(), none(), None), Speed::Factor);
        let odd = SuitePicks { speed: Some("fast".into()), ..compared() };
        assert_eq!(speed(&odd, none(), None), Speed::Factor);
        // After an ordinary run, a compare flag starts it at the default.
        assert_eq!(speed(&ordinary(), none(), Some(&against)), Speed::Factor);
    }

    /// L4: a compare run keeps its Speed row only off the default, so the
    /// file is as before task #355 when it was left; an ordinary run never.
    #[test]
    fn a_run_keeps_its_speed_off_the_default() {
        let a = opts(Some("v1"), &[]);
        let mut c = typed_compare(&a, Strictness::Exact, Some("v2"), &[]);
        let speed =
            |c: Option<&CompareOpts>| remembered(None, &a, 1, c, Columns::default(), false).speed;
        assert_eq!(speed(Some(&c)), None);
        for s in [Speed::Diff, Speed::Both, Speed::Off] {
            c.speed = s;
            assert_eq!(speed(Some(&c)).as_deref(), Some(s.as_str()));
        }
        assert_eq!(speed(None), None);
    }
}
