//! Integration and unit tests for the Rust terminal CLI (`src/cli.rs` & `src/bin/hexfield.rs`).
//!
//! Ports every test from `tests/test_cli.py` and adds coverage for CLI flags, `--version`,
//! `--games`, `--stats`, `--replay`, `--resume`, undo/luck invariance, trading/offers/counters,
//! ventures, 5-6p special building phase, and coach commands.

use std::collections::VecDeque;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use clap::Parser;
use serde_json::Map;

use hexfield::ai::{AIPlayer, Decision};
use hexfield::cli::{CliArgs, Control, Game, help_text, parse_cards, run_with_streams};
use hexfield::constants::{HOARD, PATHFINDER, RANGER, RES_NAMES, WINDFALL};
use hexfield::game::{Action, GameState, Phase};
use hexfield::record::{Record, RecordOptions, Seat};
use hexfield::rng::{PyRandom, Seed};
use hexfield::store;

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_home(label: &str) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hexfield-cli-test-{}-{}-{n}",
        std::process::id(),
        label
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp home");
    dir
}

fn to_command(s: &GameState, a: &Action) -> String {
    let bare = matches!(
        s.phase,
        Phase::SetupSettle | Phase::SetupTrail | Phase::FreeTrails
    );
    match *a {
        Action::Settle(v) => {
            if bare {
                format!("{v}")
            } else {
                format!("v {v}")
            }
        }
        Action::Trail(e) => {
            if bare {
                format!("{e}")
            } else {
                format!("tr {e}")
            }
        }
        Action::Town(v) => format!("tn {v}"),
        Action::BuyVenture => "vn".to_string(),
        Action::PlayRanger => "rg".to_string(),
        Action::PlayPathfinder => "pf".to_string(),
        Action::Roll | Action::RollForced(_) => "r".to_string(),
        Action::End | Action::EndFreeTrails => "e".to_string(),
        Action::PlayHoard(r) => format!("hoard {}", RES_NAMES[r]),
        Action::PlayWindfall(r1, r2) => format!("windfall {} {}", RES_NAMES[r1], RES_NAMES[r2]),
        Action::Bank { give, get } => format!("t {} {}", RES_NAMES[give], RES_NAMES[get]),
        Action::Discard(counts) => counts
            .iter()
            .enumerate()
            .filter(|(_, c)| **c > 0)
            .map(|(r, c)| format!("{c} {}", RES_NAMES[r]))
            .collect::<Vec<_>>()
            .join(" "),
        Action::Bandit { hex, victim } => {
            let mut out = s.board.hex_label(hex);
            if let Some(v) = victim {
                out.push(' ');
                out.push_str(&s.names[v]);
            }
            out
        }
        Action::Trade { .. } => "e".to_string(),
    }
}

fn make_game(seed: i64, seat: Option<usize>) -> Game {
    let args = CliArgs {
        opponents: 3,
        level: "hard".to_string(),
        seed: Some(Seed::from_i64(seed)),
        seat,
        name: "You".to_string(),
        no_color: true,
        no_review: false,
        no_reasoning: false,
        fast: true,
        delay: 0.0,
        no_autoroll: false,
        no_save: true,
        ..Default::default()
    };
    Game::new(args, None, None).expect("create game")
}

fn to_my_main(game: &mut Game) {
    let mut pilot = AIPlayer::new(
        Arc::clone(&game.s.board),
        "medium",
        Some(&Seed::from_i64(1)),
        "balanced",
        None,
    )
    .expect("pilot");
    while !(game.s.actor() == game.human && game.s.phase == Phase::Main) {
        let (dec, _) = pilot.decide(&game.s);
        let a = match dec {
            Decision::Propose { .. } => Action::End,
            Decision::Action(act) => act,
        };
        game.s.apply(&a).expect("advance to human main");
    }
    game.printed = game.s.events.as_ref().map_or(0, Vec::len);
}

fn scripted_answers(
    answers: &[&str],
) -> (
    VecDeque<String>,
    impl FnMut(&mut VecDeque<String>, &str) -> Option<String> + use<>,
) {
    let q: VecDeque<String> = answers.iter().map(|s| (*s).to_string()).collect();
    let f = |queue: &mut VecDeque<String>, prompt: &str| -> Option<String> {
        let next = queue
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected prompt: {prompt}"));
        Some(next)
    };
    (q, f)
}

fn scripted_game(seed: i64, opponents: usize, color: bool) -> (Game, String) {
    let args = CliArgs {
        opponents,
        level: "hard".to_string(),
        seed: Some(Seed::from_i64(seed)),
        seat: None,
        name: "You".to_string(),
        no_color: !color,
        no_review: false,
        no_reasoning: false,
        fast: true,
        delay: 0.0,
        no_autoroll: seed % 2 != 0,
        no_save: true,
        ..Default::default()
    };
    let mut game = Game::new(args, None, None).expect("create game");
    let mut pilot = AIPlayer::new(
        Arc::clone(&game.s.board),
        "medium",
        Some(&Seed::from_i64(seed)),
        "balanced",
        None,
    )
    .expect("pilot");
    let mut rnd = PyRandom::from_i64(seed);
    let mut out = Vec::new();
    let mut steps = 0usize;

    game.run_scripted(&mut out, |prompt, s| {
        steps += 1;
        assert!(steps < 50_000, "scripted game did not terminate");
        if prompt.contains("accept?") {
            let choices = ["y", "n", "hint"];
            return Some((*rnd.choice(&choices)).to_string());
        }
        if prompt.contains("really quit") {
            return Some("n".to_string());
        }
        if prompt.contains("steal from whom?") {
            let first = prompt
                .split("whom? ")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap();
            return Some(first.to_string());
        }
        if prompt.contains("whom") || prompt.contains("blank to cancel") {
            return Some(String::new());
        }
        let x = rnd.random();
        if x < 0.03 {
            return Some("hint".to_string());
        }
        if x < 0.04 {
            return Some("eval".to_string());
        }
        if x < 0.045 {
            return Some("undo".to_string());
        }
        if x < 0.05 {
            return Some("stats".to_string());
        }
        if x < 0.06 && s.phase == Phase::Main {
            return Some("offer 1 timber for 1 stone".to_string());
        }
        if x < 0.065 {
            return Some("nonsense".to_string());
        }
        let (dec, _) = pilot.decide(s);
        let a = match dec {
            Decision::Propose { .. } => Action::End,
            Decision::Action(act) => act,
        };
        Some(to_command(s, &a))
    });
    (game, String::from_utf8(out).expect("utf8"))
}

// ====================================================== ported test_cli.py

#[test]
fn test_scripted_games_complete() {
    for (seed, opp, color) in [(0, 2, false), (1, 3, true)] {
        let (game, text) = scripted_game(seed, opp, color);
        assert_eq!(game.s.phase, Phase::Over);
        assert!(!game.reviews.is_empty());
        assert!(!text.contains("review unavailable"));
        assert!(text.contains("Final scores"));
        assert!(text.contains("Your decision review"));
    }
}

#[test]
fn test_out_of_range_trail_is_rejected() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    let me = game.human;
    game.s.hands[me] = [5, 5, 0, 0, 0];
    let before = (game.s.trails[me].clone(), game.s.hands[me]);
    let (mut q, mut pull) = scripted_answers(&["tr 999", "v abc", "e"]);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("step");
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("no edge 999"), "got: {text}");
    assert!(text.contains("isn't a vertex id"), "got: {text}");
    assert_eq!((game.s.trails[me].clone(), game.s.hands[me]), before);
    assert!(game.s.clone_full().apply(&Action::Trail(999)).is_err());
}

#[test]
fn test_repeated_trade_is_all_or_nothing_and_one_undo_step() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    let me = game.human;
    let ratio = game.s.trade_ratio(me, 0);
    game.s.hands[me] = [2 * ratio + 1, 0, 0, 0, 0];
    let start = game.s.hands[me];
    let (mut q, mut pull) = scripted_answers(&["t timber stone 3", "t timber stone 2"]);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("step");
    game.flush_events(&mut out);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains(&format!("3 trades need {} timber", 3 * ratio)),
        "got: {text}"
    );
    assert_eq!(game.s.hands[me], [1, 0, 0, 0, 2]);
    assert_eq!(game.reviews.len(), 1);
    assert_eq!(text.matches('◆').count(), 1);

    let (mut q2, mut pull2) = scripted_answers(&["undo"]);
    let mut out2 = Vec::new();
    game.human_turn_step_scripted(&mut out2, &mut |p, _| pull2(&mut q2, p))
        .expect("undo step");
    assert_eq!(game.s.hands[me], start);
    assert_eq!(game.s.phase, Phase::Main);
}

#[test]
fn test_discard_reads_cards_before_commands() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    let me = game.human;
    game.s.hands[me] = [3, 2, 1, 1, 1];
    game.s.phase = Phase::Discard;
    game.s.discards.clear();
    game.s.discards.insert(me, 3);
    let (mut q, mut pull) = scripted_answers(&["c t t"]);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("discard");
    let text = String::from_utf8(out).unwrap();
    assert_eq!(game.s.hands[me], [1, 1, 1, 1, 1]);
    assert!(!text.contains("BANDIT"));
}

fn bandit_game() -> Game {
    let mut game = make_game(7, Some(3));
    game.show_board = false;
    let h = game.s.board.hex_from_label("U").expect("hex U");
    let vs = game.s.board.hex_vertices[h];
    for (q, v) in [(0usize, vs[0]), (1usize, vs[3])] {
        game.s.v_owner[v] = Some(q);
        game.s.v_level[v] = 1;
        game.s.villages[q].push(v);
        game.s.hands[q] = [1, 1, 0, 0, 0];
    }
    game.s.phase = Phase::Bandit;
    game.s.current = game.human;
    game.s.bandit_return = Phase::Main;
    game
}

#[test]
fn test_steal_prompt_needs_a_name() {
    let mut game = bandit_game();
    let second = game.s.names[1].clone();
    let second_low = second.to_lowercase();
    let (mut q, mut pull) = scripted_answers(&["U", "", "zz", "hint", &second_low]);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("bandit");
    let text = String::from_utf8(out).unwrap();
    assert!(q.is_empty());
    assert!(text.contains("Engine options"));
    let evs = game.s.events.as_ref().unwrap();
    assert!(
        evs[evs.len() - 2]
            .msg
            .contains(&format!("steals a card from {second}")),
        "events: {:?}",
        &evs[evs.len().saturating_sub(3)..]
    );
}

#[test]
fn test_steal_prompt_accepts_undo() {
    let mut game = bandit_game();
    let (mut q, mut pull) = scripted_answers(&["U", "undo"]);
    let mut out = Vec::new();
    let res = game.human_bandit_scripted(&mut out, &mut |p, _| pull(&mut q, p));
    assert_eq!(res, Err(Control::Undo));
}

fn bot_offer_game() -> (Game, usize, usize) {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    let me = game.human;
    game.s.hands.fill([0; 5]);
    game.s.hands[me] = [0, 1, 0, 0, 0];
    let (mut q, mut pull) = scripted_answers(&["e"]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("end turn");
    let bot = (me + 1) % game.s.n;
    assert_eq!(game.s.actor(), bot);
    game.s.phase = Phase::Main;
    game.s.hands.fill([0; 5]);
    game.s.hands[me] = [0, 1, 0, 0, 0];
    game.s.hands[bot] = [1, 0, 0, 0, 0];
    game.forced_bot_decision = Some((
        Decision::Propose {
            give: [1, 0, 0, 0, 0],
            get: [0, 1, 0, 0, 0],
        },
        "needs clay".to_string(),
    ));
    (game, me, bot)
}

#[test]
fn test_undo_while_answering_a_bot_offer() {
    let (mut game, me, _bot) = bot_offer_game();
    let (mut q, mut pull) = scripted_answers(&["undo"]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("step");
    let text = String::from_utf8(out).unwrap();
    assert!(!text.contains("nothing to undo"));
    assert_eq!((game.s.current, game.s.phase), (me, Phase::Main));
    assert_eq!(game.s.hands[me], [0, 1, 0, 0, 0]);
}

#[test]
fn test_undo_comes_back_to_a_bot_offer() {
    let (mut game, me, _bot) = bot_offer_game();
    let (mut q, mut pull) = scripted_answers(&["y"]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("accept");
    assert_eq!(game.s.hands[me], [1, 0, 0, 0, 0]);

    game.snapshot(None);
    let mut out_undo = Vec::new();
    assert!(game.undo(&mut out_undo));
    assert_eq!(game.s.hands[me], [0, 1, 0, 0, 0]);

    let (mut q2, mut pull2) = scripted_answers(&["n"]);
    let mut out2 = Vec::new();
    game.step_scripted(&mut out2, &mut |p, _| pull2(&mut q2, p))
        .expect("decline replayed offer");
    let text = String::from_utf8(out2).unwrap();
    assert!(q2.is_empty());
    assert!(text.contains("offers 1 timber for 1 clay"), "got: {text}");
    assert_eq!(game.s.hands[me], [0, 1, 0, 0, 0]);
}

#[test]
fn test_undo_while_discarding() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    let me = game.human;
    game.s.hands[me] = [3, 2, 1, 1, 1];
    let (mut q, mut pull) = scripted_answers(&["e"]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("end turn");

    game.s.phase = Phase::Discard;
    game.s.discards.clear();
    game.s.discards.insert(me, 4);
    let (mut q2, mut pull2) = scripted_answers(&["undo"]);
    let mut out2 = Vec::new();
    game.step_scripted(&mut out2, &mut |p, _| pull2(&mut q2, p))
        .expect("undo discard");
    assert_eq!((game.s.current, game.s.phase), (me, Phase::Main));
    assert_eq!(game.s.hands[me], [3, 2, 1, 1, 1]);
}

#[test]
fn test_undo_at_a_sub_prompt() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    game.show_board = false;
    let me = game.human;
    game.s.hands[me] = [1, 1, 1, 1, 0];
    let (mut q, mut pull) = scripted_answers(&["e"]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("end turn");
    to_my_main(&mut game);
    // Ensure a legal village spot exists deterministically so "v" opens the sub-prompt.
    if game.s.legal_villages(me, false).is_empty() {
        let free_v = (0..game.s.board.vertex_count())
            .find(|&v| game.s.vertex_free(v))
            .expect("free vertex");
        let e = game.s.board.vertex_edges[free_v][0];
        game.s.e_owner[e] = Some(me);
        game.s.trails[me].push(e);
    }
    assert!(
        !game.s.legal_villages(me, false).is_empty(),
        "need a legal village spot"
    );
    let (mut q2, mut pull2) = scripted_answers(&["v", "undo"]);
    let mut out2 = Vec::new();
    let res = game.human_main_scripted(&mut out2, &mut |p, _| pull2(&mut q2, p));
    assert_eq!(res, Err(Control::Undo));
}

#[test]
fn test_autoroll_waits_only_for_a_ranger() {
    for (card, waits) in [(HOARD, false), (RANGER, true)] {
        let mut game = make_game(7, Some(3));
        to_my_main(&mut game);
        game.show_board = false;
        let me = game.human;
        game.s.phase = Phase::PreRoll;
        game.s.venture_played = false;
        game.s.ventures[me] = [0; 6];
        game.s.new_ventures[me] = [0; 6];
        game.s.ventures[me][card] = 1;
        let (mut q, mut pull) = scripted_answers(&["r"]);
        let mut out = Vec::new();
        game.human_main_scripted(&mut out, &mut |p, _| pull(&mut q, p))
            .expect("pre_roll");
        assert_eq!(!q.is_empty(), !waits, "card={card}");
        assert_ne!(game.s.phase, Phase::PreRoll);
    }
}

// =================================================== CLI flags & binary tests

#[test]
fn test_cli_binary_version_help_and_validation() {
    let bin = env!("CARGO_BIN_EXE_hexfield");

    let ver = Command::new(bin).arg("--version").output().expect("run");
    assert!(ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ver.stdout).trim(),
        "hexfield 3.1.0"
    );

    let help = Command::new(bin).arg("--help").output().expect("run");
    assert!(help.status.success());
    let htxt = String::from_utf8_lossy(&help.stdout);
    for flag in [
        "-o, --opponents",
        "-l, --level",
        "--styles",
        "--dice",
        "--layout",
        "--seed",
        "--seat",
        "--resume",
        "--games",
        "--replay",
        "--stats",
        "--no-save",
        "--name",
        "--no-color",
        "--no-review",
        "--no-reasoning",
        "--fast",
        "--delay",
        "--no-autoroll",
    ] {
        assert!(htxt.contains(flag), "help missing {flag}:\n{htxt}");
    }

    let bad = Command::new(bin)
        .args(["-o", "2", "--seat", "4"])
        .output()
        .expect("run");
    assert!(!bad.status.success());
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        err.contains("seat must be <= number of players"),
        "got stderr: {err}"
    );
}

#[test]
fn test_cli_args_parsing_variants() {
    let a = CliArgs::try_parse_from([
        "hexfield",
        "-o",
        "4",
        "-l",
        "medium",
        "--styles",
        "trader",
        "--dice",
        "balanced",
        "--layout",
        "beginner",
        "--seed",
        "-123456789012345678901234567890123456789",
        "--seat",
        "5",
        "--no-save",
        "--name",
        "Alice",
        "--no-color",
        "--no-review",
        "--no-reasoning",
        "--fast",
        "--delay",
        "0.25",
        "--no-autoroll",
    ])
    .expect("parse full args");
    assert_eq!(a.opponents, 4);
    assert_eq!(a.level, "medium");
    assert_eq!(a.styles, "trader");
    assert_eq!(a.dice, "balanced");
    assert_eq!(a.layout, "beginner");
    assert_eq!(
        a.seed.as_ref().unwrap().to_decimal_string(),
        "-123456789012345678901234567890123456789"
    );
    assert_eq!(a.seat, Some(5));
    assert!(a.no_save);
    assert_eq!(a.name, "Alice");
    assert!(a.no_color);
    assert!(a.no_review);
    assert!(a.no_reasoning);
    assert!(a.fast);
    assert!((a.delay - 0.25).abs() < 1e-9);
    assert!(!a.autoroll());
    assert!(a.validate().is_ok());

    let r1 = CliArgs::try_parse_from(["hexfield", "--resume"]).expect("bare resume");
    assert_eq!(r1.resume.as_deref(), Some("last"));

    let r2 = CliArgs::try_parse_from(["hexfield", "--resume", "--fast"]).expect("resume + flag");
    assert_eq!(r2.resume.as_deref(), Some("last"));
    assert!(r2.fast);

    let r3 = CliArgs::try_parse_from(["hexfield", "--resume", "20260101-120000-abcdef"])
        .expect("resume id");
    assert_eq!(r3.resume.as_deref(), Some("20260101-120000-abcdef"));

    assert!(CliArgs::try_parse_from(["hexfield", "-o", "6"]).is_err());
    assert!(CliArgs::try_parse_from(["hexfield", "-l", "impossible"]).is_err());
}

#[test]
fn test_parse_cards_and_help_text() {
    assert_eq!(parse_cards(["2", "timber", "stone"]), Some([2, 0, 0, 0, 1]));
    assert_eq!(parse_cards(["t", "t", "s"]), Some([2, 0, 0, 0, 1]));
    assert_eq!(parse_cards(["2t", "1s"]), Some([2, 0, 0, 0, 1]));
    assert_eq!(
        parse_cards(["2", "timber", "and", "clay", "+", "3w"]),
        Some([2, 1, 3, 0, 0])
    );
    assert_eq!(parse_cards(["grain2"]), Some([0, 0, 0, 2, 0]));
    assert_eq!(parse_cards(["bogus"]), None);

    let h = help_text();
    for needle in [
        "COMMANDS",
        "COACHING",
        "VIEW",
        "windfall <res> <res>",
        "offer <cards> for <cards>",
        "Bandit: a hex letter",
    ] {
        assert!(h.contains(needle), "help missing {needle}");
    }
}

// =========================================== ventures, offers, coach, undo

#[test]
fn test_venture_commands_and_free_trails() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    game.show_board = false;
    let me = game.human;

    // 1. Buy venture (vn)
    game.s.hands[me] = [0, 0, 1, 1, 1];
    let before_v = game.s.venture_count(me);
    let (mut q, mut pull) = scripted_answers(&["vn"]);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("vn");
    assert_eq!(game.s.venture_count(me), before_v + 1);

    // 2. Windfall (single resource -> 2 of that resource)
    game.s.venture_played = false;
    game.s.ventures[me][WINDFALL] = 1;
    let g_before = game.s.hands[me][3];
    let (mut q, mut pull) = scripted_answers(&["windfall grain"]);
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("windfall");
    assert_eq!(game.s.hands[me][3], g_before + 2);

    // 3. Hoard
    game.s.venture_played = false;
    game.s.ventures[me][HOARD] = 1;
    let opp = (me + 1) % game.s.n;
    game.s.hands[opp][4] = 2;
    let s_before = game.s.hands[me][4];
    let (mut q, mut pull) = scripted_answers(&["hoard stone"]);
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("hoard");
    assert!(game.s.hands[me][4] >= s_before + 2);
    assert_eq!(game.s.hands[opp][4], 0);

    // 4. Pathfinder -> FreeTrails prompt -> place 2 free trails
    game.s.venture_played = false;
    game.s.ventures[me][PATHFINDER] = 1;
    let trails_before = game.s.trails[me].len();
    let (mut q, mut pull) = scripted_answers(&["pf"]);
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("pf");
    assert_eq!(game.s.phase, Phase::FreeTrails);
    for _ in 0..2 {
        if game.s.phase != Phase::FreeTrails {
            break;
        }
        let e = game.s.legal_trails(me)[0];
        let es = e.to_string();
        let (mut q2, mut pull2) = scripted_answers(&[&es]);
        game.human_turn_step_scripted(&mut out, &mut |p, _| pull2(&mut q2, p))
            .expect("free trail");
    }
    assert_eq!(game.s.phase, Phase::Main);
    assert_eq!(game.s.trails[me].len(), trails_before + 2);

    // 5. Ranger via `play ranger` -> bandit prompt
    game.s.venture_played = false;
    game.s.ventures[me][RANGER] = 1;
    let (mut q, mut pull) = scripted_answers(&["play ranger"]);
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("play ranger");
    assert_eq!(game.s.phase, Phase::Bandit);
}

#[test]
fn test_human_counter_to_bot_offer_and_human_offer_flows() {
    let (mut game, me, bot) = bot_offer_game();
    // Give both players cards so we can test invalid, identical, and real counters.
    game.s.hands[me] = [0, 2, 0, 0, 1];
    game.s.hands[bot] = [2, 0, 0, 1, 0];
    let (mut q, _pull) = scripted_answers(&[
        "c bad",
        "c timber for stone",  // human doesn't have timber
        "c clay for timber",   // identical to the offer made
        "c clay for 2 timber", // counter-offer (accepted or turned down)
        "n",                   // in case bot declined the counter
    ]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |_, _| {
        q.pop_front().or_else(|| Some("n".to_string()))
    })
    .expect("counter flow");
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("usage: c <cards you give> for <cards you get>"));
    assert!(text.contains("you don't have those cards"));
    assert!(text.contains("that is the offer you were made - answer y"));

    // Human-initiated offer that everyone declines drops its undo point cleanly.
    let mut game2 = make_game(7, Some(3));
    to_my_main(&mut game2);
    let me2 = game2.human;
    game2.s.hands.fill([0; 5]);
    game2.s.hands[me2] = [1, 0, 0, 0, 0];
    let entries_before = game2.rec.entries.len();
    let (mut q2, mut pull2) = scripted_answers(&["offer timber for stone"]);
    let mut out2 = Vec::new();
    game2
        .human_turn_step_scripted(&mut out2, &mut |p, _| pull2(&mut q2, p))
        .expect("declined offer");
    let text2 = String::from_utf8(out2).unwrap();
    assert!(text2.contains("declines"));
    assert_eq!(game2.rec.entries.len(), entries_before);
}

#[test]
fn test_coach_and_view_commands() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    game.show_board = false;
    let (mut q, mut pull) = scripted_answers(&[
        "h",
        "eval",
        "review",
        "review off",
        "review on",
        "reason",
        "reason off",
        "reason on",
        "b",
        "ids",
        "log 5",
        "cost",
        "stats",
        "help",
        "q",
        "n",
        "e",
    ]);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("commands");
    assert!(q.is_empty());
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Engine options"));
    assert!(text.contains("Engine evaluation"));
    assert!(text.contains("post-move review is off"));
    assert!(text.contains("post-move review is on"));
    assert!(text.contains("bot reasoning is off"));
    assert!(text.contains("bot reasoning is on"));
    assert!(text.contains("trail: timber+clay"));
    assert!(text.contains("Dice ("));
    assert!(text.contains("COMMANDS"));
}

#[test]
fn test_undo_keeps_drawn_dice_fixed_via_shared_luck() {
    let mut game = make_game(7, Some(3));
    game.autoroll = false;
    game.show_board = false;
    // Advance until human's first PreRoll
    let mut pilot = AIPlayer::new(
        Arc::clone(&game.s.board),
        "medium",
        Some(&Seed::from_i64(1)),
        "balanced",
        None,
    )
    .expect("pilot");
    while !(game.s.actor() == game.human && game.s.phase == Phase::PreRoll) {
        let (dec, _) = pilot.decide(&game.s);
        let a = match dec {
            Decision::Propose { .. } => Action::End,
            Decision::Action(act) => act,
        };
        game.rec.act(&mut game.s, &a, None).expect("advance");
    }
    game.printed = game.s.events.as_ref().map_or(0, Vec::len);

    // Roll once
    let (mut q1, mut pull1) = scripted_answers(&["r"]);
    let mut out = Vec::new();
    game.step_scripted(&mut out, &mut |p, _| pull1(&mut q1, p))
        .expect("first roll");
    let first_roll = game.s.last_roll.expect("rolled");

    // Undo back to PreRoll, then roll again
    let (mut q2, mut pull2) = scripted_answers(&["undo"]);
    game.step_scripted(&mut out, &mut |p, _| pull2(&mut q2, p))
        .expect("undo roll");
    assert_eq!(game.s.phase, Phase::PreRoll);

    let (mut q3, mut pull3) = scripted_answers(&["r"]);
    game.step_scripted(&mut out, &mut |p, _| pull3(&mut q3, p))
        .expect("second roll");
    assert_eq!(
        game.s.last_roll,
        Some(first_roll),
        "dice must stay identical after undo"
    );
}

#[test]
fn test_five_player_special_building_and_options() {
    let args = CliArgs {
        opponents: 4,
        level: "easy".to_string(),
        seed: Some(Seed::from_i64(42)),
        seat: Some(1),
        dice: "balanced".to_string(),
        layout: "beginner".to_string(),
        no_color: true,
        fast: true,
        delay: 0.0,
        no_save: true,
        ..Default::default()
    };
    let mut game = Game::new(args, None, None).expect("5p game");
    assert_eq!(game.s.n, 5);
    assert!(game.s.special_build);
    // Advance until human reaches Special phase (or give human cards so special build isn't skipped).
    let mut pilot = AIPlayer::new(
        Arc::clone(&game.s.board),
        "medium",
        Some(&Seed::from_i64(42)),
        "balanced",
        None,
    )
    .expect("pilot");
    let mut saw_special = false;
    for _ in 0..400 {
        if game.s.phase == Phase::Over {
            break;
        }
        if game.s.phase == Phase::Main && game.s.current != game.human {
            game.s.hands[game.human] = [2, 2, 1, 1, 0];
        }
        if game.s.actor() == game.human && game.s.phase == Phase::Special {
            saw_special = true;
            game.show_board = false;
            let (mut q, mut pull) = scripted_answers(&["e"]);
            let mut out = Vec::new();
            game.human_turn_step_scripted(&mut out, &mut |p, _| {
                assert!(p.contains("special building phase"), "prompt: {p}");
                pull(&mut q, p)
            })
            .expect("special pass");
            break;
        }
        let (dec, _) = pilot.decide(&game.s);
        let a = match dec {
            Decision::Propose { .. } => Action::End,
            Decision::Action(act) => act,
        };
        game.s.apply(&a).expect("step");
    }
    assert!(saw_special, "expected to hit 5p special building phase");
}

// ======================================== --games, --stats, --replay, --resume

#[test]
fn test_non_interactive_modes_games_stats_replay_resume() {
    let home = temp_home("modes");

    // 1. Empty store
    let mut out = Vec::new();
    let mut empty_in = Cursor::new(b"" as &[u8]);
    run_with_streams(
        &CliArgs {
            games: true,
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&out).contains("No saved games yet."));

    out.clear();
    run_with_streams(
        &CliArgs {
            stats: true,
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&out).contains("No finished games yet"));

    out.clear();
    run_with_streams(
        &CliArgs {
            resume: Some("last".to_string()),
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&out).contains("No unfinished saved game to resume."));

    // 2. Start a game with saving enabled, place first village + trail via BufRead stream, then quit
    let mut play_args = CliArgs {
        opponents: 2,
        level: "easy".to_string(),
        seed: Some(Seed::from_i64(11)),
        seat: Some(1),
        dice: "balanced".to_string(),
        layout: "beginner".to_string(),
        no_color: true,
        fast: true,
        delay: 0.0,
        no_save: false,
        ..Default::default()
    };
    let probe = Game::new_with_home(play_args.clone(), None, None, home.clone()).unwrap();
    let v0 = probe.s.legal_villages(probe.human, true)[0];
    let mut probe2 = probe.s.clone_full();
    probe2.apply(&Action::Settle(v0)).unwrap();
    let e0 = probe2.legal_setup_trails(probe.human)[0];
    let script = format!("{v0}\n{e0}\nq\ny\n");
    let mut reader = Cursor::new(script.into_bytes());
    out.clear();
    run_with_streams(&play_args, Some(&home), &mut reader, &mut out).unwrap();
    let play_txt = String::from_utf8_lossy(&out);
    assert!(play_txt.contains("balanced dice"));
    assert!(play_txt.contains("beginner board"));
    assert!(play_txt.contains("Bye!"));
    assert!(play_txt.contains("hexfield --resume "));

    // 3. --games lists the unfinished game
    out.clear();
    run_with_streams(
        &CliArgs {
            games: true,
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    let games_txt = String::from_utf8_lossy(&out);
    assert!(games_txt.contains("resume with --resume "));

    // 4. --replay last steps forward, back, jump, next turn, quit
    let mut replay_in = Cursor::new(b"\n\nb\n1\nt\nq\n".to_vec());
    out.clear();
    run_with_streams(
        &CliArgs {
            replay: Some("last".to_string()),
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut replay_in,
        &mut out,
    )
    .unwrap();
    let replay_txt = String::from_utf8_lossy(&out);
    assert!(replay_txt.contains("Replay of "));
    assert!(replay_txt.contains("move 0/"));
    assert!(replay_txt.contains("move 1/"));

    // 5. --resume picks up the unfinished game and quits cleanly on EOF
    play_args.resume = Some("last".to_string());
    let mut eof_in = Cursor::new(b"" as &[u8]);
    out.clear();
    run_with_streams(&play_args, Some(&home), &mut eof_in, &mut out).unwrap();
    let resume_txt = String::from_utf8_lossy(&out);
    assert!(resume_txt.contains("resumed at turn"));
    assert!(resume_txt.contains("Bye!"));

    // 6. Complete a saved game and verify --games and --stats
    let fin_args = CliArgs {
        opponents: 2,
        level: "hard".to_string(),
        seed: Some(Seed::from_i64(2)),
        no_color: true,
        fast: true,
        delay: 0.0,
        no_save: false,
        ..Default::default()
    };
    let mut fin_game = Game::new_with_home(fin_args, None, None, home.clone()).unwrap();
    let mut pilot = AIPlayer::new(
        Arc::clone(&fin_game.s.board),
        "medium",
        Some(&Seed::from_i64(2)),
        "balanced",
        None,
    )
    .unwrap();
    out.clear();
    fin_game.run_scripted(&mut out, |prompt, s| {
        if prompt.contains("accept?") {
            return Some("n".to_string());
        }
        if prompt.contains("steal from whom?") {
            let first = prompt
                .split("whom? ")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap();
            return Some(first.to_string());
        }
        let (dec, _) = pilot.decide(s);
        let a = match dec {
            Decision::Propose { .. } => Action::End,
            Decision::Action(act) => act,
        };
        Some(to_command(s, &a))
    });
    assert_eq!(fin_game.s.phase, Phase::Over);

    out.clear();
    run_with_streams(
        &CliArgs {
            games: true,
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&out).contains("won in "));

    out.clear();
    run_with_streams(
        &CliArgs {
            stats: true,
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    let stats_txt = String::from_utf8_lossy(&out);
    assert!(stats_txt.contains("1 finished games"), "got: {stats_txt}");
    assert!(stats_txt.contains("Accuracy "), "got: {stats_txt}");
    assert!(
        stats_txt.contains("Where the points go"),
        "got: {stats_txt}"
    );

    // 7. Multi-human saved game cannot be resumed in terminal CLI
    let multi_gid = store::new_id();
    let mut multi_rec = Record::new(
        Seed::from_i64(5),
        vec![
            Seat::human("Alice"),
            Seat::human("Bob"),
            Seat::bot("Vera", "hard", "balanced"),
        ],
        RecordOptions::default(),
        Map::new(),
        true,
    );
    store::save_in(&home, &multi_gid, &mut multi_rec, "", &Map::new()).unwrap();
    out.clear();
    run_with_streams(
        &CliArgs {
            resume: Some(multi_gid),
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(
        String::from_utf8_lossy(&out).contains(
            "That game has several human players: open it in the browser (hexfield-web)."
        )
    );

    // 8. --replay with invalid id reports error cleanly, and --games warns on other save versions
    out.clear();
    run_with_streams(
        &CliArgs {
            replay: Some("not-a-valid-id".to_string()),
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&out).contains("Can't open that game:"));

    let old_path = store::games_dir_in(&home, "")
        .unwrap()
        .join("20250101-000000-abcdef.json");
    fs::write(&old_path, r#"{"version":1,"seed":1,"seats":[]}"#).unwrap();
    out.clear();
    run_with_streams(
        &CliArgs {
            games: true,
            no_color: true,
            ..Default::default()
        },
        Some(&home),
        &mut empty_in,
        &mut out,
    )
    .unwrap();
    assert!(String::from_utf8_lossy(&out).contains("written by another version of Hexfield"));

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn test_interactive_build_prompts_and_auto_town() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    game.show_board = false;
    let me = game.human;

    // Give resources for trail + village + town
    game.s.hands[me] = [4, 4, 2, 4, 4];

    // Interactive `tr` sub-prompt: cancel with blank, then build trail
    let e = game.s.legal_trails(me)[0];
    let e_str = e.to_string();
    let answers = ["tr", "", "tr", &e_str];
    let (mut q, mut pull) = scripted_answers(&answers);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("interactive tr");
    assert!(game.s.trails[me].contains(&e));

    // Auto-town when only 1 village is legal to upgrade
    let keep_v = game.s.villages[me][0];
    for &extra_v in &game.s.villages[me][1..] {
        game.s.v_level[extra_v] = 2;
        game.s.towns[me].push(extra_v);
    }
    game.s.villages[me].retain(|&v| v == keep_v);
    assert_eq!(game.s.legal_towns(me), vec![keep_v]);
    let (mut q2, mut pull2) = scripted_answers(&["tn"]);
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull2(&mut q2, p))
        .expect("auto town");
    assert!(game.s.towns[me].contains(&keep_v));
}

#[test]
fn test_delay_validation_rejects_non_finite_negative_and_huge() {
    for bad_delay in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -0.5, 1e300] {
        let args = CliArgs {
            delay: bad_delay,
            ..Default::default()
        };
        assert!(
            args.validate().is_err(),
            "expected delay={bad_delay} to be rejected"
        );
    }

    // CLI binary invocation with `--delay inf` and `--delay 1e300` exits non-zero cleanly.
    let bin = env!("CARGO_BIN_EXE_hexfield");
    for arg in ["inf", "1e300"] {
        let out = Command::new(bin)
            .args(["--delay", arg, "--games"])
            .output()
            .expect("run hexfield");
        assert!(
            !out.status.success(),
            "expected `--delay {arg}` to fail validation"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("delay"),
            "expected delay error on stderr for `--delay {arg}`, got: {stderr}"
        );
    }
}

#[test]
fn test_bank_trade_repeat_overflow_and_discard_overflow() {
    let mut game = make_game(7, Some(3));
    to_my_main(&mut game);
    game.show_board = false;
    let me = game.human;

    // Give enough timber for a real 4:1 bank trade; overflowing repeat count must NOT execute 1 trade.
    game.s.hands[me] = [4, 0, 0, 0, 0];
    let before = game.s.hands[me];
    let answers = ["t timber stone 999999999999999999999999", "e"];
    let (mut q, mut pull) = scripted_answers(&answers);
    let mut out = Vec::new();
    game.human_turn_step_scripted(&mut out, &mut |p, _| pull(&mut q, p))
        .expect("overflow trade rejected then end");
    assert_eq!(game.s.hands[me], before, "overflow count must not trade");
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("n is the number of trades"));

    // Discard prompt with overflowing i32 sum (`2147483647t 1c`) warns cleanly instead of panicking.
    game.s.phase = Phase::Discard;
    game.s.hands[me] = [4, 4, 0, 0, 0];
    game.s.discards.clear();
    game.s.discards.insert(me, 4);
    let discard_answers = ["2147483647t 1c", "2t 2c"];
    let (mut dq, mut dpull) = scripted_answers(&discard_answers);
    out.clear();
    game.human_turn_step_scripted(&mut out, &mut |p, _| dpull(&mut dq, p))
        .expect("overflow discard warned then accepted");
    assert_eq!(game.s.hands[me], [2, 2, 0, 0, 0]);
    let dtext = String::from_utf8_lossy(&out);
    assert!(dtext.contains("need exactly 4"));
}

#[test]
fn test_selfplay_and_tune_help_smoke() {
    for (bin, expected) in [
        (env!("CARGO_BIN_EXE_selfplay"), "--levels"),
        (env!("CARGO_BIN_EXE_tune"), "--iterations"),
    ] {
        let out = Command::new(bin)
            .arg("--help")
            .output()
            .unwrap_or_else(|e| panic!("failed to run {bin} --help: {e}"));
        assert!(
            out.status.success(),
            "{bin} --help failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(expected),
            "{bin} --help missing {expected}: {stdout}"
        );
    }
}

#[test]
fn test_friendly_bandit_and_options_cli_parity() {
    use hexfield::cli::CliArgs;
    use hexfield::game::GameOptions;

    // Invalid --discard-limit fails validation cleanly.
    let bad_args = CliArgs {
        discard_limit: 3,
        ..CliArgs::default()
    };
    assert!(bad_args.validate().is_err());

    // Friendly bandit rejects protected hex cleanly instead of panicking, and replay_cmd includes all options.
    let mut game = make_game(7, Some(1));
    game.s = hexfield::game::GameState::with_options(
        GameOptions::new(3)
            .seed(7u64)
            .win_fame(8)
            .friendly_bandit(true)
            .discard_limit(9)
            .harbormaster(true),
    )
    .unwrap();
    game.rec.options.win_fame = 8;
    game.rec.options.friendly_bandit = true;
    game.rec.options.discard_limit = 9;
    game.rec.options.harbormaster = true;
    let cmd = game.replay_cmd();
    assert!(cmd.contains("--target 8"));
    assert!(cmd.contains("--friendly-bandit"));
    assert!(cmd.contains("--discard-limit 9"));
    assert!(cmd.contains("--harbormaster"));

    // Setup one village for opponent 1 (2 fame or fewer -> protected by friendly bandit).
    to_my_main(&mut game);
    game.show_board = false;
    let me = game.human;
    game.s.phase = Phase::Bandit;
    game.s.current = me;
    let legal = game.s.legal_bandit_hexes(me);
    let protected =
        (0..game.s.board.hex_count()).find(|h| *h != game.s.bandit && !legal.contains(h));
    if let (Some(prot), Some(&ok_hex)) = (protected, legal.first()) {
        let prot_lbl = game.s.board.hex_label(prot);
        let ok_lbl = game.s.board.hex_label(ok_hex);
        let answers = [prot_lbl.as_str(), ok_lbl.as_str()];
        let (mut q, mut pull) = scripted_answers(&answers);
        let mut out = Vec::new();
        game.human_bandit_scripted(&mut out, &mut |p, _| pull(&mut q, p))
            .expect("protected hex rejected without panicking");
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("friendly bandit protects"));
        assert_eq!(game.s.bandit, ok_hex);
    }
}
