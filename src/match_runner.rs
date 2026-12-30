//! Match orchestration: seat planning, trade proposal resolution, headless games, and multi-core selfplay.
//!
//! Direct port of `hexfield/match.py` plus shared match-running utilities for `selfplay` and `tune`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use crate::ai::{AIPlayer, Decision, STYLE_NAMES};
use crate::game::{Action, DiceMode, GameOptions, GameState, IllegalAction, Layout, Phase};
use crate::record::{Record, Seat};
use crate::rng::{PyRandom, Seed, fill_secure_random};

pub const AI_NAMES: [&str; 24] = [
    "Aarav", "Ananya", "Arjun", "Diya", "Kabir", "Kavya", "Rohan", "Meera", "Vikram", "Priya",
    "Dev", "Nisha", "Pranav", "Tara", "Aryan", "Riya", "Nikhil", "Sanya", "Karan", "Isha", "Varun",
    "Aditi", "Raghav", "Naina",
];

fn bot_rotation_cursor() -> &'static AtomicUsize {
    static CURSOR: OnceLock<AtomicUsize> = OnceLock::new();
    CURSOR.get_or_init(|| {
        let mut buf = [0u8; 8];
        let start = if fill_secure_random(&mut buf).is_ok() {
            (u64::from_le_bytes(buf) as usize) % AI_NAMES.len()
        } else {
            0
        };
        AtomicUsize::new(start)
    })
}

/// Deal the next `count` rotating Indian bot names, skipping any name already in `exclude`.
pub fn next_bot_names(count: usize, exclude: &[String]) -> Vec<String> {
    let n = AI_NAMES.len();
    let start = bot_rotation_cursor().fetch_add(count.max(1), Ordering::Relaxed) % n;
    let mut used: Vec<String> = exclude.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut out = Vec::with_capacity(count);
    for off in 0..n {
        if out.len() >= count {
            break;
        }
        let cand = AI_NAMES[(start + off) % n];
        let low = cand.to_ascii_lowercase();
        if !used.contains(&low) {
            used.push(low);
            out.push(cand.to_string());
        }
    }
    let mut idx = 1usize;
    while out.len() < count {
        let cand = format!("Bot {idx}");
        let low = cand.to_ascii_lowercase();
        if !used.contains(&low) {
            used.push(low);
            out.push(cand);
        }
        idx += 1;
    }
    out
}

/// Assign rotating Indian bot names to all bot seats without colliding with human names.
pub fn rotate_bot_names(seats: &mut [Seat]) {
    let humans: Vec<String> = seats
        .iter()
        .filter(|s| s.is_human())
        .map(|s| s.name.clone())
        .collect();
    let bot_count = seats.iter().filter(|s| !s.is_human()).count();
    let mut names = next_bot_names(bot_count, &humans).into_iter();
    for seat in seats.iter_mut() {
        if !seat.is_human()
            && let Some(nm) = names.next()
        {
            seat.name = nm;
        }
    }
}

/// Trim and truncate a player display name to at most 14 characters, with fallback.
pub fn clean_name(name: Option<&str>, fallback: &str) -> String {
    let trimmed = name.unwrap_or("").trim();
    let base = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    base.chars().take(14).collect()
}

/// Build the table seat list in turn order (matches `hexfield/match.py::seat_plan`).
///
/// One human keeps the classic seating (so an old seed deals the same table); multiple
/// humans are spread at random using CPython-compatible `PyRandom`.
pub fn seat_plan(
    opponents: usize,
    level: &str,
    seed: &Seed,
    seat: Option<usize>,
    name: Option<&str>,
    humans: Option<&[String]>,
    styles: &str,
) -> Result<Vec<Seat>, IllegalAction> {
    let names: Vec<String> = match humans {
        Some(hs) if !hs.is_empty() => hs
            .iter()
            .enumerate()
            .map(|(i, x)| clean_name(Some(x.as_str()), &format!("Player {}", i + 1)))
            .collect(),
        _ => vec![clean_name(name, "Player 1")],
    };
    let n = opponents + names.len();
    if !(3..=6).contains(&n) {
        return Err(IllegalAction::new("a game needs 3 to 6 players"));
    }
    if seat.is_some_and(|s| s > n) {
        return Err(IllegalAction::new("seat out of range"));
    }
    let mut rng = PyRandom::from_seed(seed);
    let mine: Vec<usize> = if names.len() == 1 {
        let s_idx = match seat {
            Some(s) if s > 0 => s - 1,
            _ => rng.randrange(n),
        };
        vec![s_idx]
    } else {
        let pop: Vec<usize> = (0..n).collect();
        let mut chosen = rng.sample(&pop, names.len());
        chosen.sort_unstable();
        chosen
    };
    let mut bots: Vec<&'static str> = AI_NAMES.to_vec();
    rng.shuffle(&mut bots);
    bots.retain(|b| !names.iter().any(|nm| nm.eq_ignore_ascii_case(b)));

    let mut pick = PyRandom::from_seed(&seed.mul_add(13, 5));
    let mut bot_idx = 0usize;
    let mut seats = Vec::with_capacity(n);
    for p in 0..n {
        if let Some(pos) = mine.iter().position(|&m| m == p) {
            seats.push(Seat::human(names[pos].clone()));
        } else {
            let style = if styles == "mixed" {
                *pick.choice(&STYLE_NAMES)
            } else {
                styles
            };
            let bname = bots[bot_idx];
            bot_idx += 1;
            seats.push(Seat::bot(bname, level, style));
        }
    }
    Ok(seats)
}

/// Strip later steps from a bot's `"plan: ..."` string so hidden cards are not revealed.
pub fn public_reason(why: &str) -> String {
    if why.is_empty() || !why.starts_with("plan:") {
        return why.to_string();
    }
    let rest = &why[5..];
    let before_eval = rest.split("  (eval").next().unwrap_or(rest);
    let first = before_eval
        .split(" -> ")
        .next()
        .unwrap_or(before_eval)
        .trim();
    let mut tail = match why.rsplit_once("(eval") {
        Some((_, after)) => format!("  (eval{after}"),
        None => String::new(),
    };
    if tail.contains("+99") || tail.len() > 18 {
        tail.clear();
    }
    format!("plan: {first}{tail}")
}

/// Choose the trade partner furthest behind: minimum `(public_fame, hand_size)`, first on tie.
pub fn pick_partner(s: &GameState, accepters: &[usize]) -> Option<usize> {
    let mut best: Option<(usize, (i32, i32))> = None;
    for &q in accepters {
        let key = (s.public_fame(q), s.hand_size(q));
        if best.is_none_or(|(_, bkey)| key < bkey) {
            best = Some((q, key));
        }
    }
    best.map(|(q, _)| q)
}

/// Counter-offers from bots that declined a trade: `[(seat, give, get, gain)]` from proposer's side.
pub fn bot_counters(
    s: &GameState,
    agents: &mut [Option<AIPlayer>],
    proposer: usize,
    give: [i32; 5],
    get: [i32; 5],
    declined: &[usize],
) -> Vec<(usize, [i32; 5], [i32; 5], f64)> {
    let mut out = Vec::new();
    for &q in declined {
        let Some(agent) = agents[q].as_mut() else {
            continue;
        };
        if let Some(c) = agent.counter_offer(s, q, proposer, give, get) {
            out.push((q, c.give, c.get, c.gain));
        }
    }
    out
}

/// Human response to a bot's trade proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HumanReply {
    Accept,
    Decline,
    /// The human made a counter-offer and the proposer already accepted and applied it.
    Traded,
}

/// Callback signature for asking a human player to respond to a bot trade offer.
pub type AskHumanFn<'a, E> = &'a mut dyn FnMut(
    &mut GameState,
    &mut [Option<AIPlayer>],
    usize,
    usize,
    [i32; 5],
    [i32; 5],
) -> Result<HumanReply, E>;

/// Callback signature for reporting a player's accept/decline reply.
pub type OnReplyFn<'a> = &'a mut dyn FnMut(&GameState, usize, bool, Option<f64>);

/// Callback signature for reporting a bot counter-offer and whether the proposer took it.
pub type OnCounterFn<'a> = &'a mut dyn FnMut(&GameState, usize, [i32; 5], [i32; 5], bool);

/// Callback signature for applying an agreed trade action.
pub type ApplyFn<'a, E> = &'a mut dyn FnMut(&mut GameState, &Action) -> Result<(), E>;

/// Offer `give` for `get` from `proposer` to every other player (matches `resolve_proposal`).
///
/// Returns `Ok(Some(partner))` if a trade was completed, or `Ok(None)` if nobody agreed.
#[allow(clippy::too_many_arguments)]
pub fn resolve_proposal_with<E>(
    s: &mut GameState,
    agents: &mut [Option<AIPlayer>],
    proposer: usize,
    give: [i32; 5],
    get: [i32; 5],
    mut ask_human: Option<AskHumanFn<'_, E>>,
    mut on_reply: Option<OnReplyFn<'_>>,
    mut on_counter: Option<OnCounterFn<'_>>,
    apply: ApplyFn<'_, E>,
) -> Result<Option<usize>, E> {
    let mut accepters = Vec::new();
    let mut declined = Vec::new();
    for q in 0..s.n {
        if q == proposer || !s.can_afford(q, &get) {
            continue;
        }
        let (ok, gain) = if agents[q].is_none() {
            match ask_human.as_mut() {
                Some(f) => match f(s, agents, q, proposer, give, get)? {
                    HumanReply::Traded => return Ok(Some(q)),
                    HumanReply::Accept => (true, None),
                    HumanReply::Decline => (false, None),
                },
                None => (false, None),
            }
        } else {
            let (ok, gain) = agents[q]
                .as_mut()
                .unwrap()
                .evaluate_offer(s, q, proposer, give, get);
            (ok, Some(gain))
        };
        if let Some(f) = on_reply.as_mut() {
            f(s, q, ok, gain);
        }
        if ok {
            accepters.push(q);
        } else {
            declined.push(q);
        }
    }
    if !accepters.is_empty() {
        let partner = pick_partner(s, &accepters).unwrap();
        let action = Action::Trade { partner, give, get };
        apply(s, &action)?;
        return Ok(Some(partner));
    }
    if agents[proposer].is_none() {
        return Ok(None);
    }
    let counters = bot_counters(s, agents, proposer, give, get, &declined);
    let mut best: Option<(f64, usize, [i32; 5], [i32; 5])> = None;
    for (q, g2, t2, _) in counters {
        let (ok, gain) = agents[proposer]
            .as_mut()
            .unwrap()
            .accepts_counter(s, proposer, g2, t2);
        if let Some(f) = on_counter.as_mut() {
            f(s, q, g2, t2, ok);
        }
        if ok && best.is_none_or(|(bg, _, _, _)| gain > bg) {
            best = Some((gain, q, g2, t2));
        }
    }
    let Some((_, partner, g2, t2)) = best else {
        return Ok(None);
    };
    let action = Action::Trade {
        partner,
        give: g2,
        get: t2,
    };
    apply(s, &action)?;
    Ok(Some(partner))
}

/// Simple headless `resolve_proposal` (alias: `resolve_offer`) applying directly onto `s`.
pub fn resolve_proposal(
    s: &mut GameState,
    agents: &mut [Option<AIPlayer>],
    proposer: usize,
    give: [i32; 5],
    get: [i32; 5],
) -> Result<Option<usize>, IllegalAction> {
    let mut apply = |st: &mut GameState, a: &Action| st.apply(a);
    resolve_proposal_with(s, agents, proposer, give, get, None, None, None, &mut apply)
}

/// Options for [`play_headless`].
#[derive(Debug, Clone)]
pub struct HeadlessOptions {
    pub max_turns: usize,
    pub verbose: bool,
    pub styles: Option<Vec<String>>,
    pub params: Option<Vec<Option<BTreeMap<String, f64>>>>,
    pub dice: DiceMode,
    pub layout: Layout,
}

impl Default for HeadlessOptions {
    fn default() -> Self {
        Self {
            max_turns: 500,
            verbose: false,
            styles: None,
            params: None,
            dice: DiceMode::Random,
            layout: Layout::Random,
        }
    }
}

/// Play one bot-only game (matches `hexfield/match.py::play_headless`).
///
/// Returns `(final_state, elapsed_secs)`.
pub fn play_headless(
    seed: Option<&Seed>,
    levels: &[String],
    opts: &HeadlessOptions,
    mut record: Option<&mut Record>,
) -> Result<(GameState, f64), String> {
    let n = levels.len();
    let mut s = match record.as_deref() {
        Some(rec) => rec.new_state()?,
        None => {
            let names: Vec<String> = (0..n).map(|i| format!("Bot{i}")).collect();
            GameState::with_options(
                GameOptions::new(n)
                    .maybe_seed(seed.cloned())
                    .names(names)
                    .dice(opts.dice)
                    .layout(opts.layout),
            )?
        }
    };
    let base_seed = seed.cloned().unwrap_or_else(Seed::zero);
    let mut agents: Vec<Option<AIPlayer>> = Vec::with_capacity(n);
    for (i, lv) in levels.iter().enumerate() {
        let style = opts
            .styles
            .as_ref()
            .and_then(|st| st.get(i))
            .map(String::as_str)
            .unwrap_or("balanced");
        let ov = opts
            .params
            .as_ref()
            .and_then(|ps| ps.get(i))
            .and_then(|x| x.as_ref());
        let bot_seed = base_seed.mul_add(31, i as i64);
        let bot = AIPlayer::new(Arc::clone(&s.board), lv, Some(&bot_seed), style, ov)?;
        agents.push(Some(bot));
    }

    #[cfg(not(target_arch = "wasm32"))]
    let t0 = Instant::now();
    #[cfg(target_arch = "wasm32")]
    let t0 = crate::record::now_unix_f64();
    while s.phase != Phase::Over && s.turn < opts.max_turns {
        let p = s.actor();
        let (decision, why) = agents[p].as_mut().unwrap().decide(&s);
        if opts.verbose {
            println!("{} {} {:?} {}", s.turn, s.names[p], decision, why);
        }
        match decision {
            Decision::Propose { give, get } => {
                let mut apply = |st: &mut GameState, a: &Action| -> Result<(), IllegalAction> {
                    if let Some(rec) = record.as_deref_mut() {
                        rec.act(st, a, None)
                    } else {
                        st.apply(a)
                    }
                };
                resolve_proposal_with(
                    &mut s,
                    &mut agents,
                    p,
                    give,
                    get,
                    None,
                    None,
                    None,
                    &mut apply,
                )
                .map_err(|e| e.to_string())?;
            }
            Decision::Action(a) => {
                if let Some(rec) = record.as_deref_mut() {
                    rec.act(&mut s, &a, Some(why)).map_err(|e| e.to_string())?;
                } else {
                    s.apply(&a).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let secs = t0.elapsed().as_secs_f64();
    #[cfg(target_arch = "wasm32")]
    let secs = (crate::record::now_unix_f64() - t0).max(0.0);
    Ok((s, secs))
}

// ====================================================== selfplay & benchmark

/// 95% Wilson score interval for a win rate (matches `tools/selfplay.py::wilson`).
pub fn wilson(wins: usize, n: usize, z: f64) -> (f64, f64) {
    if n == 0 {
        return (0.0, 1.0);
    }
    let nf = n as f64;
    let p = wins as f64 / nf;
    let d = 1.0 + z * z / nf;
    let mid = (p + z * z / (2.0 * nf)) / d;
    let half = z * (p * (1.0 - p) / nf + z * z / (4.0 * nf * nf)).sqrt() / d;
    ((mid - half).max(0.0), (mid + half).min(1.0))
}

/// All permutations of `0..n` in lexicographic order (matches `itertools.permutations(range(n))`).
pub fn permutations(n: usize) -> Vec<Vec<usize>> {
    fn build(cur: &mut Vec<usize>, used: &mut [bool], out: &mut Vec<Vec<usize>>) {
        if cur.len() == used.len() {
            out.push(cur.clone());
            return;
        }
        for i in 0..used.len() {
            if !used[i] {
                used[i] = true;
                cur.push(i);
                build(cur, used, out);
                cur.pop();
                used[i] = false;
            }
        }
    }
    let mut out = Vec::new();
    build(&mut Vec::with_capacity(n), &mut vec![false; n], &mut out);
    out
}

/// Summary of one game in a multi-game match.
#[derive(Debug, Clone)]
pub struct GameOutcome {
    pub game_idx: usize,
    pub seed: Seed,
    pub winner: Option<usize>,
    pub turns: usize,
    pub fame: Vec<i32>,
    pub secs: f64,
}

/// Aggregate result of [`run_match`].
#[derive(Debug, Clone)]
pub struct MatchResult {
    pub wins: Vec<usize>,
    pub mean_turns: f64,
    pub mean_fame: Vec<f64>,
    pub unfinished: usize,
}

/// Configuration for [`run_match`].
#[derive(Debug, Clone)]
pub struct MatchConfig {
    pub levels: Vec<String>,
    pub games: usize,
    pub seed: i64,
    pub styles: Option<Vec<String>>,
    pub params: Option<Vec<Option<BTreeMap<String, f64>>>>,
    pub dice: DiceMode,
    pub layout: Layout,
    pub max_turns: usize,
    pub jobs: Option<usize>,
}

/// Run `cfg.games` seat-rotated games in parallel across threads (matches `tools/selfplay.py::run_match`).
pub fn run_match<F>(cfg: &MatchConfig, mut on_game: Option<F>) -> Result<MatchResult, String>
where
    F: FnMut(&GameOutcome),
{
    let n = cfg.levels.len();
    let mut perms = permutations(n);
    let mut rng = PyRandom::from_u64(n as u64);
    rng.shuffle(&mut perms);

    let jobs = cfg
        .jobs
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1)
        })
        .max(1)
        .min(cfg.games.max(1));

    let work: Vec<(usize, Seed, Vec<usize>)> = (0..cfg.games)
        .map(|g| {
            let s = Seed::from_i64(cfg.seed + g as i64);
            let perm = perms[g % perms.len()].clone();
            (g, s, perm)
        })
        .collect();

    let run_one = |g: usize, seed: &Seed, perm: &[usize]| -> Result<GameOutcome, String> {
        let seat_levels: Vec<String> = perm.iter().map(|&i| cfg.levels[i].clone()).collect();
        let seat_styles = cfg
            .styles
            .as_ref()
            .map(|st| perm.iter().map(|&i| st[i].clone()).collect());
        let seat_params = cfg
            .params
            .as_ref()
            .map(|ps| perm.iter().map(|&i| ps[i].clone()).collect());
        let opts = HeadlessOptions {
            max_turns: cfg.max_turns,
            verbose: false,
            styles: seat_styles,
            params: seat_params,
            dice: cfg.dice,
            layout: cfg.layout,
        };
        let (s, dt) = play_headless(Some(seed), &seat_levels, &opts, None)?;
        let mut fame = vec![0i32; n];
        for (q, &entry) in perm.iter().enumerate() {
            fame[entry] = s.fame(q);
        }
        let winner = s.winner.map(|w| perm[w]);
        Ok(GameOutcome {
            game_idx: g,
            seed: seed.clone(),
            winner,
            turns: s.turn,
            fame,
            secs: dt,
        })
    };

    let outcomes: Vec<GameOutcome> = if jobs <= 1 {
        let mut out = Vec::with_capacity(cfg.games);
        for (g, seed, perm) in &work {
            let res = run_one(*g, seed, perm)?;
            if let Some(cb) = on_game.as_mut() {
                cb(&res);
            }
            out.push(res);
        }
        out
    } else {
        let next_idx = AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<Result<GameOutcome, String>>>> = (0..cfg.games)
            .map(|_| std::sync::Mutex::new(None))
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(|| {
                    loop {
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        if idx >= work.len() {
                            break;
                        }
                        let (g, ref seed, ref perm) = work[idx];
                        let res = run_one(g, seed, perm);
                        *slots[idx].lock().expect("slot lock") = Some(res);
                    }
                });
            }
        });
        let mut out = Vec::with_capacity(cfg.games);
        for slot in slots {
            let res = slot.into_inner().expect("slot lock").expect("completed")?;
            if let Some(cb) = on_game.as_mut() {
                cb(&res);
            }
            out.push(res);
        }
        out
    };

    let mut wins = vec![0usize; n];
    let mut total_turns = 0usize;
    let mut vps = vec![0i64; n];
    let mut unfinished = 0usize;
    for res in &outcomes {
        if let Some(w) = res.winner {
            wins[w] += 1;
        } else {
            unfinished += 1;
        }
        total_turns += res.turns;
        for (i, &f) in res.fame.iter().enumerate() {
            vps[i] += f as i64;
        }
    }
    let denom = cfg.games.max(1) as f64;
    Ok(MatchResult {
        wins,
        mean_turns: total_turns as f64 / denom,
        mean_fame: vps.into_iter().map(|v| v as f64 / denom).collect(),
        unfinished,
    })
}
