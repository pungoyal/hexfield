//! Multi-core bot-vs-bot self-play benchmark binary (replaces `tools/selfplay.py`).

use std::process::ExitCode;
use std::time::Instant;

use clap::Parser;

use hexfield::ai::{LEVEL_NAMES, STYLE_NAMES};
use hexfield::game::{DiceMode, Layout};
use hexfield::match_runner::{GameOutcome, MatchConfig, run_match, wilson};

/// Bot-vs-bot benchmark, run on every core.
///
/// Seats are rotated through every permutation so no entry benefits from going first.
/// The report gives each entry's win rate with a 95% Wilson interval.
#[derive(Debug, Parser)]
#[command(name = "selfplay", version = hexfield::VERSION)]
struct Args {
    /// Comma-separated bot levels, one per seat (3 to 6): easy, medium, hard
    #[arg(long, default_value = "hard,medium,easy")]
    levels: String,

    /// Play styles, one per seat: balanced, builder, citizen, general, trader (default: balanced)
    #[arg(long)]
    styles: Option<String>,

    /// Number of games to play
    #[arg(long, default_value_t = 30)]
    games: usize,

    /// Seed of the first game
    #[arg(long, default_value_t = 1000)]
    seed: i64,

    /// Dice mode: random or balanced
    #[arg(long, default_value = "random")]
    dice: String,

    /// Board layout: random or beginner
    #[arg(long, default_value = "random")]
    layout: String,

    /// Worker threads (default: every core)
    #[arg(long)]
    jobs: Option<usize>,

    /// Print every game
    #[arg(long)]
    verbose: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();

    let levels: Vec<String> = args
        .levels
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    if !(3..=6).contains(&levels.len())
        || levels.iter().any(|lv| !LEVEL_NAMES.contains(&lv.as_str()))
    {
        eprintln!(
            "error: need 3 to 6 levels out of {}",
            LEVEL_NAMES.join(", ")
        );
        return ExitCode::from(2);
    }

    let styles: Option<Vec<String>> = args.styles.map(|s| {
        s.split(',')
            .map(|x| x.trim().to_string())
            .collect::<Vec<_>>()
    });
    if let Some(ref st) = styles
        && (st.len() != levels.len() || st.iter().any(|x| !STYLE_NAMES.contains(&x.as_str())))
    {
        eprintln!(
            "error: --styles needs one of {} per seat",
            STYLE_NAMES.join(", ")
        );
        return ExitCode::from(2);
    }

    let dice: DiceMode = match args.dice.parse() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let layout: Layout = match args.layout.parse() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let cfg = MatchConfig {
        levels: levels.clone(),
        games: args.games,
        seed: args.seed,
        styles: styles.clone(),
        params: None,
        dice,
        layout,
        max_turns: 500,
        jobs: args.jobs,
    };

    let verbose = args.verbose;
    let t0 = Instant::now();
    let result = run_match(
        &cfg,
        Some(|o: &GameOutcome| {
            if verbose {
                let who = match o.winner {
                    Some(w) => format!("{}#{w}", levels[w]),
                    None => "nobody".to_string(),
                };
                println!(
                    "game {:3}  seed {}  turns {:3}  won by {:<10} fame {:?}  ({:.1}s)",
                    o.game_idx, o.seed, o.turns, who, o.fame, o.secs
                );
            }
        }),
    );

    let res = match result {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let fair = 100.0 / levels.len() as f64;
    let unfinished = if res.unfinished > 0 {
        format!(", {} unfinished", res.unfinished)
    } else {
        String::new()
    };
    println!(
        "\n{} games, {} players, avg {:.1} turns, {:.0}s{unfinished}",
        args.games,
        levels.len(),
        res.mean_turns,
        t0.elapsed().as_secs_f64()
    );
    for (i, lv) in levels.iter().enumerate() {
        let (lo, hi) = wilson(res.wins[i], args.games, 1.96);
        let name = match &styles {
            Some(st) => format!("{lv}#{i} {}", st[i]),
            None => format!("{lv}#{i}"),
        };
        let rate = if args.games > 0 {
            100.0 * res.wins[i] as f64 / args.games as f64
        } else {
            0.0
        };
        println!(
            "  {name:<18} won {:3}/{:<3}  {:5.1}%  (95% {:.0}%-{:.0}%)   avg {:.1} fame   fair share {:.1}%",
            res.wins[i],
            args.games,
            rate,
            lo * 100.0,
            hi * 100.0,
            res.mean_fame[i],
            fair
        );
    }

    ExitCode::SUCCESS
}
