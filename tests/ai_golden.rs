//! Golden snapshot tests and unit/integration tests for `ai`, `match_runner`, `selfplay`, and `tune`.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use hexfield::ai::{
    AIPlayer, Decision, EvalParams, Evaluator, LEVEL_NAMES, PARAM_NAMES, PlanStep, STYLE_NAMES,
    describe, style_note, verdict,
};
use hexfield::board::Board;
use hexfield::constants::{
    BADLANDS, BANK_START, CLAY, LANDMARK, LARGE_BANK_START, RANGER, TIMBER, WINDFALL,
};
use hexfield::game::{Action, DiceMode, GameOptions, GameState, Layout, Phase, SharedLuck};
use hexfield::match_runner::{
    AI_NAMES, HeadlessOptions, MatchConfig, next_bot_names, permutations, play_headless,
    public_reason, rotate_bot_names, seat_plan, wilson,
};
use hexfield::record::{Record, Seat};
use hexfield::rng::{PyRandom, Seed, new_seed};

fn fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn assert_close(actual: f64, expected: f64, tol: f64, ctx: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{ctx}: actual={actual:.9} expected={expected:.9} diff={:.2e} > tol={tol:.1e}",
        (actual - expected).abs()
    );
}

#[test]
fn golden_ai_snapshots_all_11() {
    let raw =
        fs::read_to_string(fixture_path("ai_snapshots.json")).expect("read ai_snapshots.json");
    let root: Value = serde_json::from_str(&raw).expect("parse ai_snapshots.json");
    let snaps = root["snapshots"].as_array().expect("snapshots array");
    assert_eq!(snaps.len(), 11, "expected 11 AI golden snapshots");

    for snap in snaps {
        let name = snap["name"].as_str().unwrap();
        let style = snap["style"].as_str().unwrap();
        let rec_text = serde_json::to_string(&snap["record"]).unwrap();
        let rec = Record::loads(&rec_text)
            .unwrap_or_else(|e| panic!("[{name}] failed to load record: {e}"));
        let s = rec
            .replay(None)
            .unwrap_or_else(|e| panic!("[{name}] failed to replay record: {e}"));

        let expected_actor = snap["actor"].as_u64().unwrap() as usize;
        let expected_phase = snap["phase"].as_str().unwrap();
        assert_eq!(s.actor(), expected_actor, "[{name}] actor mismatch");
        assert_eq!(s.phase.as_str(), expected_phase, "[{name}] phase mismatch");

        let seed = Seed::from_u64(1);
        let mut bot = AIPlayer::new(Arc::clone(&s.board), "hard", Some(&seed), style, None)
            .unwrap_or_else(|e| panic!("[{name}] AIPlayer::new failed: {e}"));

        // 1. Evaluator values & score on sim_view
        let v = AIPlayer::view(&s, expected_actor);
        let vals = bot.ev.values(&v, expected_actor);
        let exp_vals = snap["values"].as_array().unwrap();
        assert_eq!(vals.len(), exp_vals.len(), "[{name}] values len");
        for (i, (&a, ev)) in vals.iter().zip(exp_vals.iter()).enumerate() {
            assert_close(
                a,
                ev.as_f64().unwrap(),
                1e-6,
                &format!("[{name}] values[{i}]"),
            );
        }
        let sc = bot.ev.score(&v, expected_actor);
        assert_close(
            sc,
            snap["score"].as_f64().unwrap(),
            1e-6,
            &format!("[{name}] score"),
        );

        // 2. analyze_top5
        let top5 = bot.analyze(&s, 5);
        let exp_top5 = snap["analyze_top5"].as_array().unwrap();
        assert_eq!(top5.len(), exp_top5.len(), "[{name}] analyze_top5 len");
        for (i, (got, exp)) in top5.iter().zip(exp_top5.iter()).enumerate() {
            assert_close(
                got.score,
                exp["score"].as_f64().unwrap(),
                1e-6,
                &format!("[{name}] analyze_top5[{i}].score"),
            );
            assert_eq!(
                got.step.to_json_value(),
                exp["action"],
                "[{name}] analyze_top5[{i}].action"
            );
            assert_eq!(
                got.why,
                exp["why"].as_str().unwrap(),
                "[{name}] analyze_top5[{i}].why"
            );
        }

        // 3. best_value
        let bv = bot
            .best_value(&s)
            .unwrap_or_else(|| panic!("[{name}] best_value returned None"));
        let exp_bv = &snap["best_value"];
        assert_close(
            bv.score,
            exp_bv["score"].as_f64().unwrap(),
            1e-6,
            &format!("[{name}] best_value.score"),
        );
        assert_eq!(
            bv.step.to_json_value(),
            exp_bv["action"],
            "[{name}] best_value.action"
        );
        assert_eq!(
            bv.why,
            exp_bv["why"].as_str().unwrap(),
            "[{name}] best_value.why"
        );

        // 4. decide (use fresh bot instance just like snapshot generator)
        let mut dec_bot =
            AIPlayer::new(Arc::clone(&s.board), "hard", Some(&seed), style, None).unwrap();
        let (dec, why) = dec_bot.decide(&s);
        let exp_dec = &snap["decide"];
        assert_eq!(
            dec.to_json_value(),
            exp_dec["action"],
            "[{name}] decide.action"
        );
        assert_eq!(why, exp_dec["why"].as_str().unwrap(), "[{name}] decide.why");

        // 5. Optional propose_trades
        if let Some(exp_pt) = snap.get("propose_trades").and_then(Value::as_array) {
            let mut pt_bot =
                AIPlayer::new(Arc::clone(&s.board), "hard", Some(&seed), style, None).unwrap();
            let got_pt = pt_bot.propose_trades(&v, expected_actor);
            assert_eq!(got_pt.len(), exp_pt.len(), "[{name}] propose_trades len");
            for (i, (got, exp)) in got_pt.iter().zip(exp_pt.iter()).enumerate() {
                assert_close(
                    got.gain,
                    exp["gain"].as_f64().unwrap(),
                    1e-6,
                    &format!("[{name}] propose_trades[{i}].gain"),
                );
                let exp_give: [i32; 5] = serde_json::from_value(exp["give"].clone()).unwrap();
                let exp_get: [i32; 5] = serde_json::from_value(exp["get"].clone()).unwrap();
                assert_eq!(got.give, exp_give, "[{name}] propose_trades[{i}].give");
                assert_eq!(got.get, exp_get, "[{name}] propose_trades[{i}].get");
            }
        }

        // 6. Optional offer_evals
        if let Some(exp_oe) = snap.get("offer_evals").and_then(Value::as_array) {
            let mut oe_bot =
                AIPlayer::new(Arc::clone(&s.board), "hard", Some(&seed), style, None).unwrap();
            for (i, exp) in exp_oe.iter().enumerate() {
                let responder = exp["responder"].as_u64().unwrap() as usize;
                let proposer = exp["proposer"].as_u64().unwrap() as usize;
                let give: [i32; 5] = serde_json::from_value(exp["give"].clone()).unwrap();
                let get: [i32; 5] = serde_json::from_value(exp["get"].clone()).unwrap();
                let (ok, gain) = oe_bot.evaluate_offer(&s, responder, proposer, give, get);
                assert_eq!(
                    ok,
                    exp["accept"].as_bool().unwrap(),
                    "[{name}] offer_evals[{i}].accept"
                );
                assert_close(
                    gain,
                    exp["gain"].as_f64().unwrap(),
                    1e-6,
                    &format!("[{name}] offer_evals[{i}].gain"),
                );
                let counter = oe_bot.counter_offer(&s, responder, proposer, give, get);
                if exp["counter"].is_null() {
                    assert!(
                        counter.is_none(),
                        "[{name}] offer_evals[{i}].counter expected None"
                    );
                } else {
                    let c = counter.unwrap_or_else(|| {
                        panic!("[{name}] offer_evals[{i}].counter expected Some")
                    });
                    let ec = &exp["counter"];
                    let cg: [i32; 5] = serde_json::from_value(ec["give"].clone()).unwrap();
                    let ct: [i32; 5] = serde_json::from_value(ec["get"].clone()).unwrap();
                    assert_eq!(c.give, cg, "[{name}] offer_evals[{i}].counter.give");
                    assert_eq!(c.get, ct, "[{name}] offer_evals[{i}].counter.get");
                    assert_close(
                        c.gain,
                        ec["gain"].as_f64().unwrap(),
                        1e-6,
                        &format!("[{name}] offer_evals[{i}].counter.gain"),
                    );
                }
            }
        }
    }
}

#[test]
fn golden_seat_plans_from_boards_fixture() {
    let raw = fs::read_to_string(fixture_path("boards.json")).expect("read boards.json");
    let root: Value = serde_json::from_str(&raw).expect("parse boards.json");
    let plans = root["seat_plans"].as_array().expect("seat_plans array");
    assert!(!plans.is_empty());

    for (idx, item) in plans.iter().enumerate() {
        let a = &item["args"];
        let opponents = a["opponents"].as_u64().unwrap() as usize;
        let level = a["level"].as_str().unwrap();
        let seed: Seed = a["seed"].as_str().unwrap().parse().unwrap();
        let seat = a["seat"].as_u64().map(|v| v as usize);
        let name = a["name"].as_str();
        let humans: Option<Vec<String>> = a["humans"].as_array().map(|arr| {
            arr.iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        });
        let styles = a["styles"].as_str().unwrap();

        let got = seat_plan(
            opponents,
            level,
            &seed,
            seat,
            name,
            humans.as_deref(),
            styles,
        )
        .unwrap_or_else(|e| panic!("seat_plan[{idx}] failed: {e}"));
        let expected: Vec<Seat> = serde_json::from_value(item["seats"].clone()).unwrap();
        assert_eq!(got.len(), expected.len(), "seat_plan[{idx}] len mismatch");
        let mut seen = std::collections::HashSet::new();
        for (s_idx, (g, e)) in got.iter().zip(expected.iter()).enumerate() {
            assert_eq!(g.kind, e.kind, "seat_plan[{idx}][{s_idx}] kind");
            assert_eq!(g.level, e.level, "seat_plan[{idx}][{s_idx}] level");
            assert_eq!(g.style, e.style, "seat_plan[{idx}][{s_idx}] style");
            if e.is_human() {
                assert_eq!(g.name, e.name, "seat_plan[{idx}][{s_idx}] human name");
            } else {
                assert!(
                    AI_NAMES.contains(&g.name.as_str()),
                    "seat_plan[{idx}][{s_idx}] bot name {} not in AI_NAMES",
                    g.name
                );
            }
            assert!(
                seen.insert(g.name.to_ascii_lowercase()),
                "seat_plan[{idx}] duplicate name {}",
                g.name
            );
        }
    }
}

#[test]
fn bot_names_are_indian_and_rotate_across_games() {
    let unique: std::collections::HashSet<&str> = AI_NAMES.iter().copied().collect();
    assert_eq!(unique.len(), AI_NAMES.len(), "AI_NAMES must be unique");
    assert!(AI_NAMES.len() >= 18, "expected a wide rotating roster");
    for nm in AI_NAMES {
        assert!(nm.chars().count() <= 14, "bot name too long: {nm}");
    }

    // Eight consecutive 3-bot games should cycle through all 24 Indian names with zero repeats.
    let mut seen = std::collections::HashSet::new();
    for _ in 0..(AI_NAMES.len() / 3) {
        let mut seats = vec![
            Seat::human("You"),
            Seat::bot("placeholder", "hard", "balanced"),
            Seat::bot("placeholder", "hard", "balanced"),
            Seat::bot("placeholder", "hard", "balanced"),
        ];
        rotate_bot_names(&mut seats);
        for s in seats.iter().filter(|s| !s.is_human()) {
            assert!(AI_NAMES.contains(&s.name.as_str()));
            assert!(
                seen.insert(s.name.clone()),
                "repeated bot name before full rotation: {}",
                s.name
            );
        }
    }
    assert_eq!(seen.len(), AI_NAMES.len());

    // Excluding colliding human names (case-insensitively) skips them cleanly.
    let exclude: Vec<String> = AI_NAMES.iter().take(5).map(|s| s.to_lowercase()).collect();
    let picked = next_bot_names(5, &exclude);
    assert_eq!(picked.len(), 5);
    for nm in &picked {
        assert!(!exclude.contains(&nm.to_ascii_lowercase()));
    }
}

// ------------------------------------------------ helpers for unit/rules tests

fn to_main(s: &mut GameState, p: usize) {
    s.phase = Phase::Main;
    s.current = p;
    s.turn = 1;
}

fn put_village(s: &mut GameState, p: usize, v: usize) {
    s.v_owner[v] = Some(p);
    s.v_level[v] = 1;
    s.villages[p].push(v);
}

fn put_trail(s: &mut GameState, p: usize, e: usize) {
    s.e_owner[e] = Some(p);
    s.trails[p].push(e);
}

fn path_edges(b: &Board, start: usize, length: usize) -> Vec<usize> {
    let mut visited = vec![start];
    let mut edges = Vec::new();
    let mut cur = start;
    for _ in 0..length {
        let mut found = None;
        for &e in &b.vertex_edges[cur] {
            let (a, c) = b.edge_vertices[e];
            let nxt = if a == cur { c } else { a };
            if !visited.contains(&nxt) {
                found = Some((e, nxt));
                break;
            }
        }
        let Some((e, nxt)) = found else {
            break;
        };
        edges.push(e);
        visited.push(nxt);
        cur = nxt;
    }
    edges
}

fn trail_win_position() -> GameState {
    let mut s = GameState::new(3, Some(Seed::from_u64(6))).unwrap();
    to_main(&mut s, 0);
    let start = (0..s.board.vertex_count())
        .find(|&v| path_edges(&s.board, v, 6).len() == 6)
        .unwrap();
    let path = path_edges(&s.board, start, 6);
    put_village(&mut s, 0, start);
    for &e in &path[..3] {
        put_trail(&mut s, 0, e);
    }
    let v2 = (0..s.board.vertex_count())
        .find(|&v| s.vertex_free(v))
        .unwrap();
    put_village(&mut s, 0, v2);
    s.update_longest();
    s.ventures[0][LANDMARK] = 6;
    s.hands[0] = [2, 2, 0, 0, 0];
    s
}

fn hide_differently(s: &GameState, viewer: usize, rng: &mut PyRandom) -> GameState {
    let mut t = s.clone_full();
    for q in 0..t.n {
        if q == viewer {
            continue;
        }
        let tot = t.hand_size(q);
        let mut h = [0i32; 5];
        for _ in 0..tot {
            h[rng.randrange(5)] += 1;
        }
        t.hands[q] = h;
        for v_arr in [&mut t.ventures[q], &mut t.new_ventures[q]] {
            let n_cards: i32 = v_arr.iter().sum();
            *v_arr = [0; 6];
            for _ in 0..n_cards {
                v_arr[rng.randrange(5)] += 1;
            }
        }
    }
    if let Some(ref mut deck) = t.deck {
        rng.shuffle(deck);
    }
    t
}

#[test]
fn full_headless_games_finish_all_modes_and_styles() {
    for (seed, n) in [(1u64, 3), (2, 4)] {
        let levels = vec!["hard".to_string(); n];
        let (s, _) = play_headless(
            Some(&Seed::from_u64(seed)),
            &levels,
            &HeadlessOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(s.phase, Phase::Over);
        assert!(s.fame(s.winner.unwrap()) >= 10);
        for r in 0..5 {
            let total = s.bank[r] + (0..n).map(|q| s.hands[q][r]).sum::<i32>();
            assert_eq!(total, BANK_START);
        }
    }

    // 5-player and 6-player large board with special building phase
    for (n, seed) in [(5, 21u64), (6, 22)] {
        let levels = vec!["medium".to_string(); n];
        let (s, _) = play_headless(
            Some(&Seed::from_u64(seed)),
            &levels,
            &HeadlessOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(s.phase, Phase::Over);
        assert!(s.fame(s.winner.unwrap()) >= 10);
        let total: i32 = s.bank.iter().sum::<i32>() + (0..n).map(|q| s.hand_size(q)).sum::<i32>();
        assert_eq!(total, 5 * LARGE_BANK_START);
    }

    // Balanced dice + beginner board
    let opts = HeadlessOptions {
        dice: DiceMode::Balanced,
        layout: Layout::Beginner,
        ..HeadlessOptions::default()
    };
    let (s, _) = play_headless(
        Some(&Seed::from_u64(31)),
        &vec!["medium".to_string(); 3],
        &opts,
        None,
    )
    .unwrap();
    assert_eq!(s.phase, Phase::Over);
    assert_eq!(s.board.layout, Layout::Beginner);

    // Every play style finishes cleanly
    let opts4 = HeadlessOptions {
        styles: Some(STYLE_NAMES[..4].iter().map(|s| s.to_string()).collect()),
        ..HeadlessOptions::default()
    };
    let (s4, _) = play_headless(
        Some(&Seed::from_u64(40)),
        &vec!["medium".to_string(); 4],
        &opts4,
        None,
    )
    .unwrap();
    assert_eq!(s4.phase, Phase::Over);

    let opts3 = HeadlessOptions {
        styles: Some(STYLE_NAMES[2..].iter().map(|s| s.to_string()).collect()),
        ..HeadlessOptions::default()
    };
    let (s3, _) = play_headless(
        Some(&Seed::from_u64(41)),
        &vec!["medium".to_string(); 3],
        &opts3,
        None,
    )
    .unwrap();
    assert_eq!(s3.phase, Phase::Over);
}

#[test]
fn ai_takes_winning_town() {
    let mut s = GameState::new(3, Some(Seed::from_u64(6))).unwrap();
    to_main(&mut s, 0);
    for v in [0, 2, 9, 20, 30] {
        put_village(&mut s, 0, v);
    }
    s.ventures[0][LANDMARK] = 4;
    s.hands[0] = [0, 0, 0, 2, 3];
    let mut bot = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    let (dec, _) = bot.decide(&s);
    assert!(matches!(dec, Decision::Action(Action::Town(_))));
}

#[test]
fn win_search_finds_two_trail_great_trail() {
    let s = trail_win_position();
    let mut ai = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    let line = ai
        .find_win(&AIPlayer::view(&s, 0), 0, 4000, 10)
        .expect("should find 2-trail win");
    assert_eq!(line.len(), 2);
    assert!(line.iter().all(|a| matches!(a, Action::Trail(_))));

    for level in LEVEL_NAMES {
        let mut t = s.clone_full();
        let mut bot = AIPlayer::new(
            Arc::clone(&t.board),
            level,
            Some(&Seed::from_u64(2)),
            "balanced",
            None,
        )
        .unwrap();
        for _ in 0..2 {
            let (dec, why) = bot.decide(&t);
            let Decision::Action(a) = dec else {
                panic!("expected trail action, got {dec:?}");
            };
            assert!(matches!(a, Action::Trail(_)));
            assert!(why.starts_with("winning line"), "{why}");
            t.apply(&a).unwrap();
        }
        assert_eq!(t.winner, Some(0), "level {level} did not win");
    }
}

#[test]
fn win_search_plays_windfall() {
    let mut s = GameState::new(3, Some(Seed::from_u64(6))).unwrap();
    to_main(&mut s, 0);
    put_village(&mut s, 0, 0);
    let e = s.board.vertex_edges[0][0];
    let (a, b) = s.board.edge_vertices[e];
    let w = if a == 0 { b } else { a };
    let e2 = *s.board.vertex_edges[w].iter().find(|&&x| x != e).unwrap();
    put_trail(&mut s, 0, e);
    put_trail(&mut s, 0, e2);
    s.ventures[0][LANDMARK] = 8;
    s.ventures[0][WINDFALL] = 1;
    s.hands[0] = [0, 0, 1, 1, 0];
    assert!(!s.legal_villages(0, false).is_empty());

    let mut ai = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    let (dec, why) = ai.decide(&s);
    assert_eq!(
        dec,
        Decision::Action(Action::PlayWindfall(TIMBER, CLAY)),
        "{why}"
    );
    let Decision::Action(a1) = dec else {
        unreachable!()
    };
    s.apply(&a1).unwrap();
    let (dec2, _) = ai.decide(&s);
    let Decision::Action(a2) = dec2 else {
        panic!("expected settle");
    };
    s.apply(&a2).unwrap();
    assert_eq!(s.winner, Some(0));
}

#[test]
fn win_search_does_not_count_on_a_steal() {
    let mut s = GameState::new(3, Some(Seed::from_u64(6))).unwrap();
    to_main(&mut s, 0);
    put_village(&mut s, 0, 0);
    let e = s.board.vertex_edges[0][0];
    let (a, b) = s.board.edge_vertices[e];
    let w = if a == 0 { b } else { a };
    let e2 = *s.board.vertex_edges[w].iter().find(|&&x| x != e).unwrap();
    put_trail(&mut s, 0, e);
    put_trail(&mut s, 0, e2);
    s.ventures[0][LANDMARK] = 8;
    s.ventures[0][RANGER] = 1;
    s.hands[0] = [1, 0, 1, 1, 0];
    s.hands[1] = [0, 5, 0, 0, 0];
    let v1 = (0..s.board.vertex_count())
        .find(|&v| s.vertex_free(v) && !s.board.vertex_hexes[v].contains(&s.bandit))
        .unwrap();
    put_village(&mut s, 1, v1);
    let b_row: Vec<[f64; 5]> = (0..3).map(|q| s.hands[q].map(|x| x as f64)).collect();
    s.belief = Some(vec![b_row; 3]);

    let mut ai = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    assert!(ai.find_win(&AIPlayer::view(&s, 0), 0, 4000, 10).is_none());
}

#[test]
fn coach_rates_missing_a_win_as_blunder() {
    let s = trail_win_position();
    let mut coach = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    let best = coach.best_value(&s).unwrap();
    assert!(matches!(best.step, PlanStep::Action(Action::Trail(_))));
    assert!(best.why.contains("wins the game"), "{}", best.why);
    assert!(best.score < 100.0);

    let end_val = coach.value_of_action(&s, &Action::End);
    assert!(best.score - end_val >= 1.0);
    assert_eq!(verdict(best.score - end_val).name, "blunder");
    let best_a = best.step.first_action();
    assert_close(
        coach.value_of_action(&s, &best_a),
        best.score,
        1e-6,
        "best action val",
    );
    assert!(matches!(
        coach.analyze(&s, 1)[0].step,
        PlanStep::Action(Action::Trail(_))
    ));

    // Also test review_move helper
    let rev = coach.review_move(&s, &Action::End, 1).unwrap();
    assert_eq!(rev.verdict.name, "blunder");
    assert!(rev.delta >= 1.0);
}

#[test]
fn rolling_before_a_ranger_is_not_a_mistake() {
    for seed in 0..6u64 {
        let mut s = GameState::new(3, Some(Seed::from_u64(seed))).unwrap();
        to_main(&mut s, 0);
        s.phase = Phase::PreRoll;
        let h = (0..s.board.hex_count())
            .find(|&h| s.board.hex_resource[h] != BADLANDS && h != s.bandit)
            .unwrap();
        let vh0 = s.board.hex_vertices[h][0];
        put_village(&mut s, 1, vh0);
        let v0 = (0..s.board.vertex_count())
            .find(|&v| s.vertex_free(v) && !s.board.vertex_hexes[v].contains(&s.bandit))
            .unwrap();
        put_village(&mut s, 0, v0);
        s.hands[1] = [2, 2, 2, 2, 2];
        let b_row: Vec<[f64; 5]> = (0..3).map(|q| s.hands[q].map(|x| x as f64)).collect();
        s.belief = Some(vec![b_row; 3]);
        s.ventures[0][RANGER] = 1;

        let mut coach = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
        let ranked = coach.rank_preroll(&AIPlayer::view(&s, 0), 0);
        let roll_sc = ranked
            .iter()
            .find(|r| r.step == PlanStep::Action(Action::Roll))
            .unwrap()
            .score;
        let ranger_sc = ranked
            .iter()
            .find(|r| r.step == PlanStep::Action(Action::PlayRanger))
            .unwrap()
            .score;
        assert!(ranger_sc - roll_sc < 0.05);
        assert_close(
            coach.value_of_action(&s, &Action::Roll),
            roll_sc,
            1e-6,
            "roll val",
        );
    }
}

#[test]
fn setup_scores_are_fame_equivalents() {
    let mut spreads = Vec::new();
    for seed in 0..8u64 {
        let mut s = GameState::new(3, Some(Seed::from_u64(seed))).unwrap();
        let mut ai = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
        let (Decision::Action(a), _) = ai.decide(&s) else {
            panic!("expected settle");
        };
        s.apply(&a).unwrap();
        let ranked = ai.rank_setup_trails(&s, s.actor());
        spreads.push(ranked.first().unwrap().score - ranked.last().unwrap().score);
    }
    spreads.sort_by(|a, b| a.total_cmp(b));
    assert!(spreads[spreads.len() / 2] < 0.5);
}

#[test]
fn bots_decide_the_same_whatever_is_hidden() {
    let mut rnd = PyRandom::from_u64(5);
    let mut checked = 0usize;
    for game in 0..2u64 {
        let mut s =
            GameState::with_options(GameOptions::new(4).seed(new_seed()).luck(SharedLuck::new()))
                .unwrap();
        let mut bots: Vec<AIPlayer> = (0..4)
            .map(|p| AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(game * 10 + p))))
            .collect();
        while s.phase != Phase::Over && s.turn < 30 {
            let p = s.actor();
            let hidden = hide_differently(&s, p, &mut rnd);
            let saved = bots[p].save_state();
            let (a, _) = bots[p].decide(&s);
            let after = bots[p].save_state();
            bots[p].restore_state(saved);
            let (a_hid, _) = bots[p].decide(&hidden);
            assert_eq!(a_hid, a, "turn {}, phase {:?}", s.turn, s.phase);
            assert_eq!(bots[p].save_state(), after);
            checked += 1;
            if let Decision::Propose { give, get } = a {
                for (q, bot) in bots.iter_mut().enumerate() {
                    if q != p {
                        let seen = bot.evaluate_offer(&s, q, p, give, get);
                        let hid = hide_differently(&s, q, &mut rnd);
                        let seen_h = bot.evaluate_offer(&hid, q, p, give, get);
                        assert_eq!(seen_h, seen);
                    }
                }
                continue;
            }
            if let Decision::Action(act) = a {
                s.apply(&act).unwrap();
            }
        }
    }
    assert!(checked > 150, "checked={checked}");
}

#[test]
fn offer_judged_without_proposers_hidden_cards() {
    let mut gains = Vec::new();
    for hidden in [LANDMARK, RANGER] {
        let mut s = GameState::new(3, Some(Seed::from_u64(5))).unwrap();
        to_main(&mut s, 0);
        for v in [0, 9, 20, 30] {
            put_village(&mut s, 0, v);
        }
        s.ventures[0][hidden] = 4;
        s.hands[0] = [0, 0, 1, 2, 2];
        s.hands[1] = [0, 0, 0, 0, 2];
        let b_row: Vec<[f64; 5]> = (0..3).map(|q| s.hands[q].map(|x| x as f64)).collect();
        s.belief = Some(vec![b_row; 3]);
        let mut ai = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
        let (_, g) = ai.evaluate_offer(&s, 1, 0, [0, 0, 1, 0, 0], [0, 0, 0, 0, 1]);
        gains.push(g);
    }
    assert_close(gains[0], gains[1], 1e-6, "hidden venture invariance");
}

#[test]
fn counter_offer_properties() {
    let mut found = 0usize;
    for seed in 0..12u64 {
        let mut s = GameState::new(3, Some(Seed::from_u64(seed))).unwrap();
        while s.phase.is_setup() {
            let a = s.legal_actions(false)[0].clone();
            s.apply(&a).unwrap();
        }
        s.phase = Phase::Main;
        s.current = 0;
        s.hands[0] = [3, 3, 2, 0, 0];
        s.hands[1] = [0, 0, 0, 3, 3];
        let b_row: Vec<[f64; 5]> = (0..3).map(|q| s.hands[q].map(|x| x as f64)).collect();
        s.belief = Some(vec![b_row; 3]);
        let mut bot = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(seed)));
        let give = [1, 0, 0, 0, 0];
        let get = [0, 0, 0, 0, 2];
        let (ok, _) = bot.evaluate_offer(&s, 1, 0, give, get);
        let c = bot.counter_offer(&s, 1, 0, give, get);
        if ok || c.is_none() {
            continue;
        }
        found += 1;
        let c = c.unwrap();
        assert_ne!((c.give, c.get), (give, get));
        assert!(bot.evaluate_offer(&s, 1, 0, c.give, c.get).0);
        assert!(s.can_afford(1, &c.get));
        assert!(c.give.iter().sum::<i32>() >= give.iter().sum::<i32>());
        assert!(c.get.iter().sum::<i32>() <= get.iter().sum::<i32>());
        assert!(c.gain > 0.0);
    }
    assert!(found > 0, "no position produced a counter-offer");

    // No counter if responder has no cards
    let mut s = GameState::new(3, Some(Seed::from_u64(9))).unwrap();
    while s.phase.is_setup() {
        let a = s.legal_actions(false)[0].clone();
        s.apply(&a).unwrap();
    }
    s.phase = Phase::Main;
    s.current = 0;
    s.hands[1] = [0; 5];
    let mut bot = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    assert!(
        bot.counter_offer(&s, 1, 0, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1])
            .is_none()
    );
}

#[test]
fn helpers_and_metadata() {
    assert_eq!(PARAM_NAMES.len(), 38);
    for st in STYLE_NAMES {
        assert!(!style_note(st).is_empty());
        assert!(EvalParams::for_style(st).is_ok());
    }
    assert!(
        EvalParams::make("balanced", Some(&[("nonexistent".to_string(), 1.0)].into())).is_err()
    );

    assert_eq!(
        public_reason("plan: buy venture -> play Ranger  (eval +0.53)"),
        "plan: buy venture  (eval +0.53)"
    );
    assert_eq!(
        public_reason("plan: town at 12 [x]  (eval +999.12)"),
        "plan: town at 12 [x]"
    );
    assert_eq!(public_reason("keeps cards"), "keeps cards");

    let (lo, hi) = wilson(74, 100, 1.96);
    assert!(lo > 0.60 && hi < 0.85);
    assert_eq!(permutations(3).len(), 6);
    assert_eq!(permutations(4).len(), 24);

    // Coach evaluate_players & describe
    let s = GameState::new(3, Some(Seed::from_u64(42))).unwrap();
    let coach = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    let rows = coach.evaluate_players(&s, 0);
    assert_eq!(rows.len(), 3);
    assert_eq!(describe(&s, &PlanStep::Action(Action::Roll)), "roll");
    let _ev = Evaluator::with_default_params(Arc::clone(&s.board));

    // Match runner smoke check (3 games)
    let cfg = MatchConfig {
        levels: vec!["hard".into(), "medium".into(), "easy".into()],
        games: 3,
        seed: 1000,
        styles: None,
        params: None,
        dice: DiceMode::Random,
        layout: Layout::Random,
        max_turns: 500,
        jobs: Some(2),
    };
    let res = hexfield::match_runner::run_match(&cfg, None::<fn(&_)>).unwrap();
    assert_eq!(res.wins.iter().sum::<usize>() + res.unfinished, 3);
}

#[test]
fn coach_reviews_trade_with_fractional_belief_and_rejects_illegal_action() {
    let mut s = GameState::new(3, Some(Seed::from_u64(42))).unwrap();
    to_main(&mut s, 0);
    s.hands[0] = [1, 0, 0, 0, 0];
    s.hands[1] = [0, 0, 0, 0, 1];
    s.hands[2] = [0; 5];
    // Simulate fractional belief after an unseen steal between bots: viewer believes partner 1
    // has only 0.7 stone, even though partner 1 actually holds 1 stone and accepted the trade.
    s.belief = Some(vec![
        vec![
            [1.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0, 0.7],
            [0.0; 5],
        ],
        vec![[0.0; 5]; 3],
        vec![[0.0; 5]; 3],
    ]);

    let trade = Action::Trade {
        partner: 1,
        give: [1, 0, 0, 0, 0],
        get: [0, 0, 0, 0, 1],
    };

    let mut floored = s.clone_full();
    floored.belief.as_mut().unwrap()[0][1][4] = 1.0;

    let mut coach = AIPlayer::hard(Arc::clone(&s.board), Some(&Seed::from_u64(1)));
    let val_frac = coach
        .try_value_of_action(&s, &trade)
        .expect("trade should be scorable with fractional belief");
    let val_exact = coach
        .try_value_of_action(&floored, &trade)
        .expect("trade should be scorable with exact belief");
    assert_close(val_frac, val_exact, 1e-9, "fractional vs exact trade value");

    let rev_frac = coach.review_move(&s, &trade, 1).unwrap();
    let rev_exact = coach.review_move(&floored, &trade, 1).unwrap();
    assert_close(rev_frac.mine, rev_exact.mine, 1e-9, "review mine");
    assert_close(rev_frac.best, rev_exact.best, 1e-9, "review best");

    // An illegal action must return None instead of silently scoring the unchanged state.
    let illegal = Action::Town(0);
    assert!(coach.try_value_of_action(&s, &illegal).is_none());
    assert!(coach.review_move(&s, &illegal, 1).is_none());

    // describe_action must not panic on an out-of-range bandit victim.
    let txt = hexfield::ai::describe_action(
        &s,
        &Action::Bandit {
            hex: 0,
            victim: Some(999),
        },
    );
    assert!(txt.starts_with("bandit to "));
}
