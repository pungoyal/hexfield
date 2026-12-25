//! SPSA evaluation weight tuner binary (replaces `tools/tune.py`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;

use hexfield::ai::{EvalParams, LEVEL_NAMES, PARAM_NAMES};
use hexfield::game::{DiceMode, Layout};
use hexfield::match_runner::{GameOutcome, MatchConfig, run_match, wilson};
use hexfield::rng::PyRandom;

/// Trading thresholds are left alone: against copies of itself a bot "learns" to refuse every deal.
const FROZEN: [&str; 2] = ["trade_margin", "propose_gain"];

/// Tune the bots' evaluation weights by self-play (SPSA).
#[derive(Debug, Parser)]
#[command(name = "tune", version = hexfield::VERSION)]
struct Args {
    #[arg(long, default_value_t = 60)]
    iterations: usize,

    /// Games per iteration (or for --validate)
    #[arg(long, default_value_t = 48)]
    games: usize,

    #[arg(long, default_value = "hard")]
    level: String,

    /// Size of each trial change (log scale; 0.10 = 10%)
    #[arg(long, default_value_t = 0.10)]
    nudge: f64,

    /// Learning rate
    #[arg(long, default_value_t = 0.03)]
    step: f64,

    /// Tune just these parameters
    #[arg(long, num_args = 0..)]
    only: Option<Vec<String>>,

    #[arg(long, default_value_t = 7)]
    seed: i64,

    #[arg(long)]
    jobs: Option<usize>,

    /// Write the weights here after every iteration
    #[arg(long)]
    out: Option<PathBuf>,

    /// Play a saved set against the current weights instead
    #[arg(long, value_name = "FILE")]
    validate: Option<PathBuf>,
}

fn duel(
    a: &BTreeMap<String, f64>,
    b: &BTreeMap<String, f64>,
    games: usize,
    seed: i64,
    level: &str,
    jobs: Option<usize>,
) -> Result<(usize, usize), String> {
    let cfg = MatchConfig {
        levels: vec![level.to_string(); 4],
        games,
        seed,
        styles: None,
        params: Some(vec![
            Some(a.clone()),
            Some(a.clone()),
            Some(b.clone()),
            Some(b.clone()),
        ]),
        dice: DiceMode::Random,
        layout: Layout::Random,
        max_turns: 500,
        jobs,
    };
    let res = run_match(&cfg, None::<fn(&GameOutcome)>)?;
    let wa = res.wins[0] + res.wins[1];
    let wb = res.wins[2] + res.wins[3];
    Ok((wa, wb))
}

fn validate(
    params: &BTreeMap<String, f64>,
    games: usize,
    seed: i64,
    level: &str,
    jobs: Option<usize>,
) -> Result<(usize, usize), String> {
    let empty = BTreeMap::new();
    let (wa, wb) = duel(params, &empty, games, seed, level, jobs)?;
    let total = wa + wb;
    let (lo, hi) = wilson(wa, total, 1.96);
    println!(
        "tuned {wa} - {wb} current   tuned share {:.1}%  (95% {:.1}%-{:.1}%)",
        100.0 * wa as f64 / total.max(1) as f64,
        lo * 100.0,
        hi * 100.0
    );
    let verdict = if lo > 0.5 {
        "adopt it"
    } else if hi > 0.5 {
        "not shown to be stronger: keep the current weights"
    } else {
        "weaker: keep the current weights"
    };
    println!("{verdict}");
    Ok((wa, wb))
}

fn tune(args: &Args) -> Result<BTreeMap<String, f64>, String> {
    let defaults = EvalParams::default();
    let names: Vec<String> = PARAM_NAMES
        .iter()
        .filter(|&&k| {
            !FROZEN.contains(&k)
                && match &args.only {
                    Some(only) if !only.is_empty() => only.iter().any(|x| x == k),
                    _ => true,
                }
        })
        .map(|&s| s.to_string())
        .collect();
    if names.is_empty() {
        return Err("no parameters selected to tune".to_string());
    }

    let mut theta: BTreeMap<String, f64> = names
        .iter()
        .map(|k| (k.clone(), defaults.get(k).unwrap().ln()))
        .collect();
    let mut rng = PyRandom::from_i64(args.seed);
    let mut seed = args.seed * 100_000;
    let t0 = Instant::now();

    for it in 1..=args.iterations {
        let a = args.step / ((it + 10) as f64).powf(0.602) * 11.0_f64.powf(0.602);
        let c = args.nudge / (it as f64).powf(0.101);
        let mut delta: BTreeMap<String, f64> = BTreeMap::new();
        let mut plus: BTreeMap<String, f64> = BTreeMap::new();
        let mut minus: BTreeMap<String, f64> = BTreeMap::new();
        for k in &names {
            let d = *rng.choice(&[-1.0_f64, 1.0_f64]);
            delta.insert(k.clone(), d);
            let th = theta[k];
            plus.insert(k.clone(), (th + c * d).exp());
            minus.insert(k.clone(), (th - c * d).exp());
        }
        let (wp, wm) = duel(&plus, &minus, args.games, seed, &args.level, args.jobs)?;
        seed += args.games as i64;
        let decided = (wp + wm).max(1) as f64;
        let grad = (wp as f64 - wm as f64) / decided / (2.0 * c);
        for k in &names {
            let d = delta[k];
            *theta.get_mut(k).unwrap() += a * grad * d;
        }
        let mut moved = names.clone();
        moved.sort_by(|x, y| {
            let dx = (theta[x] - defaults.get(x).unwrap().ln()).abs();
            let dy = (theta[y] - defaults.get(y).unwrap().ln()).abs();
            dy.total_cmp(&dx)
        });
        let top3: Vec<String> = moved
            .iter()
            .take(3)
            .map(|k| format!("{k} x{:.2}", theta[k].exp() / defaults.get(k).unwrap()))
            .collect();
        println!(
            "iter {it:3}  plus {wp:2} - {wm:2} minus   step {a:.4}   biggest changes: {}   ({:.0}s)",
            top3.join(", "),
            t0.elapsed().as_secs_f64()
        );
        let _ = io::stdout().flush();

        if let Some(ref path) = args.out {
            let mut out_map = serde_json::Map::new();
            for k in &names {
                let rounded = (theta[k].exp() * 10_000.0).round() / 10_000.0;
                out_map.insert(k.clone(), serde_json::json!(rounded));
            }
            let text = serde_json::to_string_pretty(&out_map)
                .map_err(|e| format!("failed to format JSON: {e}"))?;
            fs::write(path, text)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
        }
    }

    Ok(theta.into_iter().map(|(k, v)| (k, v.exp())).collect())
}

fn main() -> ExitCode {
    let args = Args::parse();
    if !LEVEL_NAMES.contains(&args.level.as_str()) {
        eprintln!(
            "error: unknown level '{}' (expected one of {})",
            args.level,
            LEVEL_NAMES.join(", ")
        );
        return ExitCode::from(2);
    }

    if let Some(ref file) = args.validate {
        let text = match fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error reading {}: {e}", file.display());
                return ExitCode::FAILURE;
            }
        };
        let loaded: BTreeMap<String, f64> = match serde_json::from_str(&text) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error parsing {}: {e}", file.display());
                return ExitCode::FAILURE;
            }
        };
        if let Err(e) = validate(
            &loaded,
            args.games,
            args.seed * 7919,
            &args.level,
            args.jobs,
        ) {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    let params = match tune(&args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("\nvalidating against the current weights...");
    let val_games = (args.games * 4).max(200);
    if let Err(e) = validate(&params, val_games, args.seed * 7919, &args.level, args.jobs) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
