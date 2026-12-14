//! `elsecall scorecard`: gathers the fleet's history, or reads an exported
//! trace, scores it, and compares it with the saved baseline.
use clap::Args;
use elsecall_contract::failure::{Failure, Result};
use elsecall_contract::scheduling_model::timestamp::Timestamp;
use elsecall_host::paths::Paths;
use elsecall_reports::report_cli::since;
use elsecall_reports::report_facts::window::invalid;
use elsecall_reports::scorecard::{
    self, Scorecard, baseline,
    comparison::{self, Comparison},
    input::Input,
    span::{self, Rule, Span},
};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Args, Debug)]
pub struct ScorecardArgs {
    /// The window's start: a duration back from now (from the trace's end with
    /// --trace), such as 7d, or an RFC 3339 time; at most 30 days. Without it:
    /// since every member began running this build's admission settings, or
    /// the last 7 days before any did (a whole --trace file)
    #[arg(long)]
    pub since: Option<String>,
    /// The window's end, as an RFC 3339 time [default: now, or the trace's end]
    #[arg(long)]
    pub until: Option<String>,
    /// Score an exported trace file (elsecall trace export) instead of asking the fleet
    #[arg(long)]
    pub trace: Option<PathBuf>,
    /// Save this scorecard as the baseline later ones compare with [default
    /// file: scorecard-baseline.json in Elsecall's data directory]
    #[arg(long, value_name = "PATH", num_args = 0..=1, conflicts_with_all = ["baseline", "no_compare"])]
    #[allow(clippy::option_option)]
    pub save_baseline: Option<Option<PathBuf>>,
    /// Compare with this baseline file instead of the saved one
    #[arg(long, conflicts_with = "no_compare")]
    pub baseline: Option<PathBuf>,
    /// Do not compare with any baseline
    #[arg(long)]
    pub no_compare: bool,
}

/// The most history a member keeps, less a minute so a window that starts at
/// the limit is still inside it once the request arrives.
const FULL_HISTORY: Duration = Duration::from_secs(30 * 24 * 3600 - 60);

pub async fn run(paths: &Paths, args: ScorecardArgs) -> Result<serde_json::Value> {
    let now = Timestamp::now();
    let (input, source) = match &args.trace {
        Some(path) => (read_trace(path)?, "trace_file"),
        None => (gather(paths, &args, now).await?, "fleet"),
    };
    let span = window(&args, &input, now)?;
    let card = scorecard::score(&input, span);
    let default_path = paths.data.join(baseline::FILE_NAME);
    let mut saved = None;
    let mut compared: Option<(Comparison, PathBuf)> = None;
    if let Some(path) = &args.save_baseline {
        let path = path.clone().unwrap_or(default_path);
        baseline::write(&path, &card, now)?;
        saved = Some(path);
    } else if !args.no_compare {
        let path = args.baseline.clone().unwrap_or(default_path);
        match baseline::read(&path)? {
            Some(base) => {
                compared = Some((
                    comparison::compare(&card, &base.scorecard, Some(base.saved_at)),
                    path,
                ))
            }
            None if args.baseline.is_some() => {
                return Err(invalid(
                    "The baseline file named by --baseline does not exist.",
                ));
            }
            None => {}
        }
    }
    Ok(document(&card, source, saved, compared))
}

fn document(
    card: &Scorecard,
    source: &str,
    saved: Option<PathBuf>,
    compared: Option<(Comparison, PathBuf)>,
) -> serde_json::Value {
    let summary = comparison::summary(card, compared.as_ref().map(|(c, _)| c));
    let mut data = serde_json::to_value(card).expect("a scorecard serializes");
    data["source"] = source.into();
    data["summary"] = summary.into();
    data["baseline_saved"] = serde_json::to_value(saved).expect("a path serializes");
    data["baseline"] =
        serde_json::to_value(compared.as_ref().map(|(_, p)| p)).expect("a path serializes");
    data["comparison"] =
        serde_json::to_value(compared.map(|(c, _)| c)).expect("a comparison serializes");
    data
}

fn read_trace(path: &Path) -> Result<Input> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum File {
        Bare(Box<Input>),
        Wrapped { data: Box<Input> },
    }
    let bytes = std::fs::read(path).map_err(|e| Failure::io("Read the workload trace", e))?;
    match serde_json::from_slice::<File>(&bytes) {
        Ok(File::Bare(input) | File::Wrapped { data: input }) => Ok(*input),
        Err(_) => Err(invalid(
            "The trace file is not a workload trace; export one with elsecall trace export.",
        )),
    }
}

/// The fleet's history over what the window could need: from `--since`, or
/// all a member keeps so the window can start when the new settings did.
async fn gather(paths: &Paths, args: &ScorecardArgs, now: Timestamp) -> Result<Input> {
    let until = elsecall_reports::workload::bounds::until(args.until.as_deref(), now)?;
    let start = match &args.since {
        Some(text) => since(text, now)?,
        None => {
            Timestamp::from_millis(now.millis().saturating_sub(FULL_HISTORY.as_millis() as u64))
        }
    };
    let trace = elsecall_tuning::trace_cli::collect(paths, start, until).await?;
    let value = serde_json::to_value(&trace).expect("a trace serializes");
    serde_json::from_value(value).map_err(|_| {
        Failure::new(
            "invalid_trace",
            "The fleet's history could not be read as a workload trace.",
            "Check elsecall fleet, then retry.",
        )
    })
}

fn window(args: &ScorecardArgs, input: &Input, now: Timestamp) -> Result<Span> {
    let file = args.trace.is_some();
    let until = match &args.until {
        Some(text) => Timestamp::parse_rfc3339(text)
            .ok_or_else(|| invalid("--until must be an RFC 3339 time."))?,
        None if file => input.until,
        None => now,
    };
    if let Some(text) = &args.since {
        let reference = if file { input.until.min(now) } else { now };
        let start = since(text, reference)?;
        if start >= until {
            return Err(invalid("--since must be before --until."));
        }
        return Ok(Span::new(start, until, Rule::Since));
    }
    if let Some(span) = span::deployment(input, until) {
        return Ok(span);
    }
    Ok(if file {
        Span::new(input.since, until, Rule::TraceSpan)
    } else {
        Span::new(
            Timestamp::from_millis(
                until
                    .millis()
                    .saturating_sub(span::DEFAULT_PERIOD.as_millis() as u64),
            ),
            until,
            Rule::LastSevenDays,
        )
    })
}
