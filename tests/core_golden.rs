//! Comprehensive golden-fixture verification and ported unit tests for the Rust core engine
//! (`constants`, `rng`, `board`, `game`, `record`, `store`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use hexfield::board::Board;
use hexfield::constants::{
    BADLANDS, BEGINNER_TILES, CLAY, COST_VILLAGE, DockKind, GRAIN, HOARD, LANDMARK,
    LARGE_NUMBER_BAG, LARGE_TILE_BAG, PATHFINDER, RANGER, STONE, TIMBER, WINDFALL, WOOL, parse_res,
};
use hexfield::game::{
    Action, DiceMode, GameOptions, GameState, Layout, Luck, LuckStream, Phase, SharedLuck,
    fmt_cards, great_trail,
};
use hexfield::record::{Entry, Record, RecordOptions, Seat};
use hexfield::rng::{PyRandom, Seed, new_seed};
use hexfield::store;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn temp_home(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hexfield-core-test-{}-{tag}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn put_village(s: &mut GameState, p: usize, v: usize, town: bool) {
    s.v_owner[v] = Some(p);
    s.v_level[v] = if town { 2 } else { 1 };
    if town {
        s.towns[p].push(v);
    } else {
        s.villages[p].push(v);
    }
}

fn put_trail(s: &mut GameState, p: usize, e: usize) {
    s.e_owner[e] = Some(p);
    s.trails[p].push(e);
}

fn to_main(s: &mut GameState, p: usize) {
    s.phase = Phase::Main;
    s.current = p;
    s.turn = 1;
}

fn path_edges(b: &Board, start: usize, n: usize) -> Vec<usize> {
    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(start);
    let mut v = start;
    for _ in 0..n {
        for &e in &b.vertex_edges[v] {
            let (a, c) = b.edge_vertices[e];
            let w = if a == v { c } else { a };
            if !seen.contains(&w) {
                edges.push(e);
                seen.insert(w);
                v = w;
                break;
            }
        }
    }
    edges
}

fn bot_seats(n: usize) -> Vec<Seat> {
    (0..n)
        .map(|i| Seat::bot(format!("Bot{i}"), "medium", "balanced"))
        .collect()
}

fn assert_state_matches_snapshot(s: &GameState, exp: &Value, label: &str) {
    assert_eq!(s.n, exp["n"].as_u64().unwrap() as usize, "{label}: n");
    assert_eq!(
        s.turn,
        exp["turn"].as_u64().unwrap() as usize,
        "{label}: turn"
    );
    assert_eq!(
        s.phase.as_str(),
        exp["phase"].as_str().unwrap(),
        "{label}: phase"
    );
    assert_eq!(
        s.current,
        exp["current"].as_u64().unwrap() as usize,
        "{label}: current"
    );
    assert_eq!(
        s.actor(),
        exp["actor"].as_u64().unwrap() as usize,
        "{label}: actor"
    );
    let exp_winner = exp["winner"].as_i64().unwrap();
    assert_eq!(
        s.winner.map_or(-1, |w| w as i64),
        exp_winner,
        "{label}: winner"
    );
    assert_eq!(
        s.setup_idx,
        exp["setup_idx"].as_u64().unwrap() as usize,
        "{label}: setup_idx"
    );
    let exp_lv = exp["last_village"].as_i64().unwrap();
    assert_eq!(
        s.last_village.map_or(-1, |v| v as i64),
        exp_lv,
        "{label}: last_village"
    );
    let got_roll = s
        .last_roll
        .map(|(d1, d2, tot)| json!([d1.map(|x| x as u64), d2.map(|x| x as u64), tot as u64]));
    match got_roll {
        None => assert!(exp["last_roll"].is_null(), "{label}: last_roll"),
        Some(v) => assert_eq!(v, exp["last_roll"], "{label}: last_roll"),
    }
    assert_eq!(
        s.bandit,
        exp["bandit"].as_u64().unwrap() as usize,
        "{label}: bandit"
    );
    assert_eq!(
        s.longest.map_or(-1, |x| x as i64),
        exp["longest"].as_i64().unwrap(),
        "{label}: longest"
    );
    assert_eq!(
        s.patrol.map_or(-1, |x| x as i64),
        exp["patrol"].as_i64().unwrap(),
        "{label}: patrol"
    );
    assert_eq!(
        s.venture_played,
        exp["venture_played"].as_bool().unwrap(),
        "{label}: venture_played"
    );
    assert_eq!(
        s.free_trails,
        exp["free_trails"].as_u64().unwrap() as usize,
        "{label}: free_trails"
    );
    assert_eq!(
        s.trades_this_turn,
        exp["trades_this_turn"].as_u64().unwrap() as usize,
        "{label}: trades_this_turn"
    );
    assert_eq!(
        s.special_build,
        exp["special_build"].as_bool().unwrap(),
        "{label}: special_build"
    );
    let exp_sq: Vec<usize> = serde_json::from_value(exp["special_queue"].clone()).unwrap();
    assert_eq!(s.special_queue, exp_sq, "{label}: special_queue");
    let exp_disc: BTreeMap<String, i32> = serde_json::from_value(exp["discards"].clone()).unwrap();
    let got_disc: BTreeMap<String, i32> = s
        .discards
        .iter()
        .map(|(&k, &v)| (k.to_string(), v))
        .collect();
    assert_eq!(got_disc, exp_disc, "{label}: discards");
    let exp_bank: [i32; 5] = serde_json::from_value(exp["bank"].clone()).unwrap();
    assert_eq!(s.bank, exp_bank, "{label}: bank");
    assert_eq!(
        s.deck_size(),
        exp["deck_size"].as_u64().unwrap() as usize,
        "{label}: deck_size"
    );
    let exp_deck: Vec<usize> = serde_json::from_value(exp["deck"].clone()).unwrap();
    assert_eq!(s.deck.as_ref().unwrap(), &exp_deck, "{label}: deck");
    let exp_hands: Vec<[i32; 5]> = serde_json::from_value(exp["hands"].clone()).unwrap();
    assert_eq!(s.hands, exp_hands, "{label}: hands");
    let exp_ventures: Vec<[i32; 6]> = serde_json::from_value(exp["ventures"].clone()).unwrap();
    assert_eq!(s.ventures, exp_ventures, "{label}: ventures");
    let exp_new_v: Vec<[i32; 6]> = serde_json::from_value(exp["new_ventures"].clone()).unwrap();
    assert_eq!(s.new_ventures, exp_new_v, "{label}: new_ventures");
    let exp_rangers: Vec<i32> = serde_json::from_value(exp["rangers"].clone()).unwrap();
    assert_eq!(s.rangers, exp_rangers, "{label}: rangers");
    let exp_villages: Vec<Vec<usize>> = serde_json::from_value(exp["villages"].clone()).unwrap();
    assert_eq!(s.villages, exp_villages, "{label}: villages");
    let exp_towns: Vec<Vec<usize>> = serde_json::from_value(exp["towns"].clone()).unwrap();
    assert_eq!(s.towns, exp_towns, "{label}: towns");
    let exp_trails: Vec<Vec<usize>> = serde_json::from_value(exp["trails"].clone()).unwrap();
    assert_eq!(s.trails, exp_trails, "{label}: trails");
    let exp_tlen: Vec<usize> = serde_json::from_value(exp["trail_len"].clone()).unwrap();
    assert_eq!(s.trail_len, exp_tlen, "{label}: trail_len");
    let exp_pfame: Vec<i32> = serde_json::from_value(exp["public_fame"].clone()).unwrap();
    let got_pfame: Vec<i32> = (0..s.n).map(|p| s.public_fame(p)).collect();
    assert_eq!(got_pfame, exp_pfame, "{label}: public_fame");
    let exp_fame: Vec<i32> = serde_json::from_value(exp["fame"].clone()).unwrap();
    let got_fame: Vec<i32> = (0..s.n).map(|p| s.fame(p)).collect();
    assert_eq!(got_fame, exp_fame, "{label}: fame");
    let exp_lm: Vec<i32> = serde_json::from_value(exp["landmarks"].clone()).unwrap();
    let got_lm: Vec<i32> = (0..s.n).map(|p| s.landmarks(p)).collect();
    assert_eq!(got_lm, exp_lm, "{label}: landmarks");
    let exp_rh: [u32; 13] = serde_json::from_value(exp["roll_hist"].clone()).unwrap();
    assert_eq!(s.roll_hist, exp_rh, "{label}: roll_hist");
    if let Some(ec) = exp.get("event_count").and_then(Value::as_u64) {
        assert_eq!(
            s.events.as_ref().unwrap().len(),
            ec as usize,
            "{label}: event_count"
        );
    }
}

// ============================================================================
// 1. Golden Fixtures: boards.json (RNG vectors, Boards, GameInits)
// ============================================================================

#[derive(Deserialize)]
struct BoardsFixture {
    rng_vectors: Vec<RngVector>,
    boards: Vec<BoardFixture>,
    game_inits: Vec<GameInitFixture>,
}

#[derive(Deserialize)]
struct RngVector {
    seed: String,
    getrandbits_32: Vec<u32>,
    getrandbits_128: Vec<String>,
    randrange_1_30: Vec<usize>,
    randrange_30: Vec<usize>,
    shuffle_19: Vec<usize>,
    sample_6: Vec<u8>,
    randint_1_6: Vec<i64>,
    uniform_neg1_1: Vec<f64>,
}

#[derive(Deserialize)]
struct BoardFixture {
    name: String,
    seed: String,
    large: bool,
    layout: Layout,
    uniform: bool,
    #[serde(rename = "H")]
    h: usize,
    #[serde(rename = "V")]
    v: usize,
    #[serde(rename = "E")]
    e: usize,
    width: usize,
    height: usize,
    hex_resource: Vec<usize>,
    hex_number: Vec<u8>,
    badlands: usize,
    badlands_hexes: Vec<usize>,
    docks: Vec<(usize, DockKind)>,
    vertex_dock: Vec<Option<DockKind>>,
    hex_pips: Vec<u8>,
    vertex_total_pips: Vec<u8>,
    scarcity: [f64; 5],
    topology: Option<TopologyFixture>,
}

#[derive(Deserialize)]
struct TopologyFixture {
    coords: Vec<(i32, i32)>,
    hex_xy: Vec<(i32, i32)>,
    vertex_xy: Vec<(i32, i32)>,
    hex_vertices: Vec<[usize; 6]>,
    vertex_hexes: Vec<Vec<usize>>,
    edge_vertices: Vec<(usize, usize)>,
    vertex_edges: Vec<Vec<usize>>,
    vertex_neighbors: Vec<Vec<usize>>,
    edge_hexes: Vec<Vec<usize>>,
    hex_neighbors: Vec<Vec<usize>>,
    center: (f64, f64),
}

#[derive(Deserialize)]
struct GameInitFixture {
    n_players: usize,
    seed: String,
    dice: DiceMode,
    layout: Layout,
    use_luck: bool,
    board_large: bool,
    board_uniform: bool,
    hex_resource: Vec<usize>,
    hex_number: Vec<u8>,
    docks: Vec<(usize, DockKind)>,
    deck: Vec<usize>,
    legacy_rolls_10: Vec<(u8, u8, u8)>,
}

#[test]
fn golden_rng_vectors_match_cpython_bit_for_bit() {
    let text = fs::read_to_string(fixture_path("boards.json")).unwrap();
    let fixture: BoardsFixture = serde_json::from_str(&text).unwrap();
    assert_eq!(fixture.rng_vectors.len(), 10);

    for vec in &fixture.rng_vectors {
        let seed = Seed::from_decimal_str(&vec.seed).unwrap();
        // Verify exact decimal round-trip and raw JSON integer serialization.
        assert_eq!(seed.to_decimal_string(), vec.seed);
        let json_num = serde_json::to_string(&seed).unwrap();
        assert_eq!(json_num, vec.seed);
        let parsed_seed: Seed = serde_json::from_str(&json_num).unwrap();
        assert_eq!(parsed_seed, seed);

        let mut rng = PyRandom::from_seed(&seed);
        let got_32: Vec<u32> = (0..vec.getrandbits_32.len())
            .map(|_| rng.getrandbits_u32(32))
            .collect();
        assert_eq!(
            got_32, vec.getrandbits_32,
            "seed={} getrandbits_32",
            vec.seed
        );

        let got_128: Vec<String> = (0..vec.getrandbits_128.len())
            .map(|_| rng.getrandbits_seed(128).to_decimal_string())
            .collect();
        assert_eq!(
            got_128, vec.getrandbits_128,
            "seed={} getrandbits_128",
            vec.seed
        );

        let got_rr30: Vec<usize> = (0..vec.randrange_1_30.len())
            .map(|_| rng.randrange(1usize << 30))
            .collect();
        assert_eq!(
            got_rr30, vec.randrange_1_30,
            "seed={} randrange_1_30",
            vec.seed
        );

        let got_r30: Vec<usize> = (0..vec.randrange_30.len())
            .map(|_| rng.randrange(30))
            .collect();
        assert_eq!(got_r30, vec.randrange_30, "seed={} randrange_30", vec.seed);

        let mut arr: Vec<usize> = (0..19).collect();
        rng.shuffle(&mut arr);
        assert_eq!(arr, vec.shuffle_19, "seed={} shuffle_19", vec.seed);

        let samp = rng.sample(&[6u8, 6, 6, 8, 8, 8], 6);
        assert_eq!(samp, vec.sample_6, "seed={} sample_6", vec.seed);

        let got_ri: Vec<i64> = (0..vec.randint_1_6.len())
            .map(|_| rng.randint(1, 6))
            .collect();
        assert_eq!(got_ri, vec.randint_1_6, "seed={} randint_1_6", vec.seed);

        for (i, &exp_u) in vec.uniform_neg1_1.iter().enumerate() {
            let got_u = rng.uniform(-1.0, 1.0);
            assert!(
                (got_u - exp_u).abs() < 1e-11,
                "seed={} uniform[{i}]: got={got_u} exp={exp_u}",
                vec.seed
            );
        }
    }
}

#[test]
fn golden_boards_match_python_bit_for_bit() {
    let text = fs::read_to_string(fixture_path("boards.json")).unwrap();
    let fixture: BoardsFixture = serde_json::from_str(&text).unwrap();
    assert_eq!(fixture.boards.len(), 9);

    for bf in &fixture.boards {
        let seed = Seed::from_decimal_str(&bf.seed).unwrap();
        let b = Board::new(Some(&seed), bf.large, bf.layout, bf.uniform);
        assert_eq!(b.hex_count(), bf.h, "{}: H", bf.name);
        assert_eq!(b.vertex_count(), bf.v, "{}: V", bf.name);
        assert_eq!(b.edge_count(), bf.e, "{}: E", bf.name);
        assert_eq!(b.width, bf.width, "{}: width", bf.name);
        assert_eq!(b.height, bf.height, "{}: height", bf.name);
        assert_eq!(b.hex_resource, bf.hex_resource, "{}: hex_resource", bf.name);
        assert_eq!(b.hex_number, bf.hex_number, "{}: hex_number", bf.name);
        assert_eq!(b.badlands, bf.badlands, "{}: badlands", bf.name);
        assert_eq!(
            b.badlands_hexes, bf.badlands_hexes,
            "{}: badlands_hexes",
            bf.name
        );
        assert_eq!(b.docks, bf.docks, "{}: docks", bf.name);
        assert_eq!(b.vertex_dock, bf.vertex_dock, "{}: vertex_dock", bf.name);
        assert_eq!(b.hex_pips, bf.hex_pips, "{}: hex_pips", bf.name);
        assert_eq!(
            b.vertex_total_pips, bf.vertex_total_pips,
            "{}: vertex_total_pips",
            bf.name
        );
        for r in 0..5 {
            assert!(
                (b.scarcity[r] - bf.scarcity[r]).abs() < 1e-11,
                "{}: scarcity[{r}] got={} exp={}",
                bf.name,
                b.scarcity[r],
                bf.scarcity[r]
            );
        }
        if let Some(ref topo) = bf.topology {
            assert_eq!(b.coords, topo.coords, "{}: coords", bf.name);
            assert_eq!(b.hex_xy, topo.hex_xy, "{}: hex_xy", bf.name);
            assert_eq!(b.vertex_xy, topo.vertex_xy, "{}: vertex_xy", bf.name);
            assert_eq!(
                b.hex_vertices, topo.hex_vertices,
                "{}: hex_vertices",
                bf.name
            );
            assert_eq!(
                b.vertex_hexes, topo.vertex_hexes,
                "{}: vertex_hexes",
                bf.name
            );
            assert_eq!(
                b.edge_vertices, topo.edge_vertices,
                "{}: edge_vertices",
                bf.name
            );
            assert_eq!(
                b.vertex_edges, topo.vertex_edges,
                "{}: vertex_edges",
                bf.name
            );
            assert_eq!(
                b.vertex_neighbors, topo.vertex_neighbors,
                "{}: vertex_neighbors",
                bf.name
            );
            assert_eq!(b.edge_hexes, topo.edge_hexes, "{}: edge_hexes", bf.name);
            assert_eq!(
                b.hex_neighbors, topo.hex_neighbors,
                "{}: hex_neighbors",
                bf.name
            );
            assert!(
                (b.center.0 - topo.center.0).abs() < 1e-11
                    && (b.center.1 - topo.center.1).abs() < 1e-11,
                "{}: center",
                bf.name
            );
        }
    }
}

#[test]
fn golden_game_inits_match_python_bit_for_bit() {
    let text = fs::read_to_string(fixture_path("boards.json")).unwrap();
    let fixture: BoardsFixture = serde_json::from_str(&text).unwrap();
    assert_eq!(fixture.game_inits.len(), 8);

    for gi in &fixture.game_inits {
        let seed = Seed::from_decimal_str(&gi.seed).unwrap();
        let mut opts = GameOptions::new(gi.n_players)
            .seed(seed)
            .dice(gi.dice)
            .layout(gi.layout);
        if gi.use_luck {
            opts = opts.luck(SharedLuck::new());
        }
        let mut s = GameState::with_options(opts).unwrap();
        assert_eq!(s.board.large, gi.board_large);
        assert_eq!(s.board.uniform, gi.board_uniform);
        assert_eq!(s.board.hex_resource, gi.hex_resource);
        assert_eq!(s.board.hex_number, gi.hex_number);
        assert_eq!(s.board.docks, gi.docks);
        assert_eq!(s.deck.as_ref().unwrap(), &gi.deck);
        if !gi.use_luck {
            let mut rolls = Vec::new();
            for _ in 0..gi.legacy_rolls_10.len() {
                s.phase = Phase::PreRoll;
                s.hands = vec![[0; 5]; s.n];
                s.apply(&Action::Roll).unwrap();
                let (d1, d2, tot) = s.last_roll.unwrap();
                rolls.push((d1.unwrap(), d2.unwrap(), tot));
            }
            assert_eq!(rolls, gi.legacy_rolls_10);
        }
    }
}

// ============================================================================
// 2. Golden Fixtures: saved_games.json (Full v2 & v3 replays)
// ============================================================================

#[test]
fn golden_saved_games_replay_identically_and_roundtrip() {
    let text = fs::read_to_string(fixture_path("saved_games.json")).unwrap();
    // Parse top-level array using RawValue for each record so integer seeds stay exact!
    #[derive(Deserialize)]
    struct SavedGamesFile {
        games: Vec<SavedGameCase>,
    }
    #[derive(Deserialize)]
    struct SavedGameCase {
        name: String,
        record: Box<serde_json::value::RawValue>,
        expected: Value,
        expected_belief_p0: Vec<[f64; 5]>,
    }

    let file: SavedGamesFile = serde_json::from_str(&text).unwrap();
    assert_eq!(file.games.len(), 4);

    for case in &file.games {
        let rec = Record::loads(case.record.get())
            .unwrap_or_else(|e| panic!("failed to load {}: {e}", case.name));
        let s = rec
            .replay(None)
            .unwrap_or_else(|e| panic!("failed to replay {}: {e}", case.name));
        assert_state_matches_snapshot(&s, &case.expected, &case.name);

        let b0 = &s.belief.as_ref().unwrap()[0];
        assert_eq!(b0.len(), case.expected_belief_p0.len());
        for (q, (got, exp)) in b0.iter().zip(&case.expected_belief_p0).enumerate() {
            for r in 0..5 {
                assert!(
                    (got[r] - exp[r]).abs() < 1e-6,
                    "{}: belief[0][{q}][{r}] got={} exp={}",
                    case.name,
                    got[r],
                    exp[r]
                );
            }
        }

        // Verify JSON round-trip preserves version, luck presence, exact seed, and replay.
        let dumped = rec.dumps();
        let rec2 = Record::loads(&dumped).unwrap();
        assert_eq!(rec2.version(), rec.version(), "{}: version", case.name);
        assert_eq!(rec2.seed, rec.seed, "{}: seed", case.name);
        assert_eq!(
            rec2.luck.is_some(),
            rec.luck.is_some(),
            "{}: luck presence",
            case.name
        );
        if rec.version() == 2 {
            assert!(
                !dumped.contains("\"luck\""),
                "{}: v2 must omit luck",
                case.name
            );
        }
        let s2 = rec2.replay(None).unwrap();
        assert_state_matches_snapshot(&s2, &case.expected, &format!("{} roundtrip", case.name));
    }
}

// ============================================================================
// 3. Golden Fixtures: rules_edge_cases.json
// ============================================================================

#[test]
fn golden_rules_edge_cases_match_python() {
    let text = fs::read_to_string(fixture_path("rules_edge_cases.json")).unwrap();
    let d: Value = serde_json::from_str(&text).unwrap();

    // 1. Setup snake draft (4p beginner)
    let setup_case = &d["setup_snake_draft_4p_beginner"];
    let mut s = GameState::with_options(
        GameOptions::new(4)
            .seed(setup_case["seed"].as_u64().unwrap())
            .layout(Layout::Beginner),
    )
    .unwrap();
    for step in setup_case["trace"].as_array().unwrap() {
        let actor = step["actor"].as_u64().unwrap() as usize;
        assert_eq!(s.actor(), actor);
        assert_eq!(s.phase.as_str(), step["phase_before"].as_str().unwrap());
        let action: Action = serde_json::from_value(step["action"].clone()).unwrap();
        s.apply(&action).unwrap();
        assert_eq!(s.phase.as_str(), step["phase_after"].as_str().unwrap());
        let exp_hand: [i32; 5] = serde_json::from_value(step["hands_p"].clone()).unwrap();
        assert_eq!(s.hands[actor], exp_hand);
    }
    assert_state_matches_snapshot(&s, &setup_case["final"], "setup_snake_draft_4p_beginner");

    // 2. Bank shortage (single taker vs multi taker)
    let bs = &d["bank_shortage"];
    let h = bs["hex"].as_u64().unwrap() as usize;
    let v0 = bs["v0"].as_u64().unwrap() as usize;
    let v2 = bs["v2"].as_u64().unwrap() as usize;
    let res = s.board.hex_resource[h];
    let num = s.board.hex_number[h];

    let mut s1 = s.clone_full();
    s1.v_owner = vec![None; s1.board.vertex_count()];
    s1.v_level = vec![0; s1.board.vertex_count()];
    s1.villages = vec![Vec::new(); 4];
    s1.towns = vec![Vec::new(); 4];
    put_village(&mut s1, 0, v0, true);
    s1.hands = vec![[0; 5]; 4];
    s1.bank = [19; 5];
    s1.bank[res] = 1;
    s1.phase = Phase::PreRoll;
    s1.apply(&Action::RollForced(num)).unwrap();
    assert_state_matches_snapshot(&s1, &bs["single_taker_after"], "bank_shortage_single");

    let mut s2 = s.clone_full();
    s2.v_owner = vec![None; s2.board.vertex_count()];
    s2.v_level = vec![0; s2.board.vertex_count()];
    s2.villages = vec![Vec::new(); 4];
    s2.towns = vec![Vec::new(); 4];
    put_village(&mut s2, 0, v0, false);
    put_village(&mut s2, 1, v2, false);
    s2.hands = vec![[0; 5]; 4];
    s2.bank = [19; 5];
    s2.bank[res] = 1;
    s2.phase = Phase::PreRoll;
    s2.apply(&Action::RollForced(num)).unwrap();
    assert_state_matches_snapshot(&s2, &bs["multi_taker_after"], "bank_shortage_multi");

    // 3. Discard and bandit steal + belief matrix (constructed with Luck so deck is unshuffled)
    let dbs = &d["discard_and_bandit_steal"];
    let mut sd = GameState::with_options(
        GameOptions::new(4)
            .seed(setup_case["seed"].as_u64().unwrap())
            .layout(Layout::Beginner)
            .luck(SharedLuck::from_luck(Luck {
                dice: vec![],
                steal: vec![dbs["steal_draw"].as_u64().unwrap()],
                deck: vec![],
            })),
    )
    .unwrap();
    for step in setup_case["trace"].as_array().unwrap() {
        let action: Action = serde_json::from_value(step["action"].clone()).unwrap();
        sd.apply(&action).unwrap();
    }
    sd.hands = vec![
        [2, 2, 2, 1, 1],
        [3, 2, 2, 1, 1],
        [2, 2, 1, 1, 1],
        [2, 2, 2, 2, 2],
    ];
    let exact_belief: Vec<Vec<[f64; 5]>> = (0..4)
        .map(|_| (0..4).map(|q| sd.hands[q].map(|x| x as f64)).collect())
        .collect();
    sd.belief = Some(exact_belief);
    sd.apply(&Action::RollForced(7)).unwrap();
    assert_state_matches_snapshot(&sd, &dbs["after_roll7"], "discard_after_roll7");

    sd.apply(&Action::Discard([1, 1, 1, 1, 0])).unwrap();
    sd.apply(&Action::Discard([2, 1, 1, 0, 0])).unwrap();
    sd.apply(&Action::Discard([1, 1, 1, 1, 1])).unwrap();
    assert_state_matches_snapshot(&sd, &dbs["after_discards"], "discard_after_discards");

    let target_hex = dbs["target_hex"].as_u64().unwrap() as usize;
    sd.apply(&Action::Bandit {
        hex: target_hex,
        victim: Some(1),
    })
    .unwrap();
    assert_state_matches_snapshot(&sd, &dbs["after_bandit"], "discard_after_bandit");

    let exp_belief: Vec<Vec<[f64; 5]>> =
        serde_json::from_value(dbs["belief_after"].clone()).unwrap();
    let got_belief = sd.belief.as_ref().unwrap();
    for v in 0..4 {
        for q in 0..4 {
            for r in 0..5 {
                assert!(
                    (got_belief[v][q][r] - exp_belief[v][q][r]).abs() < 1e-9,
                    "belief[{v}][{q}][{r}] got={} exp={}",
                    got_belief[v][q][r],
                    exp_belief[v][q][r]
                );
            }
        }
    }

    // 4. Ventures (Windfall, Hoard, Pathfinder, 3x Ranger Largest Patrol)
    let vc = &d["ventures"];
    let mut sv = s.clone_full();
    sv.apply(&Action::RollForced(6)).unwrap();
    sv.ventures[0][WINDFALL] = 1;
    sv.ventures[0][HOARD] = 1;
    sv.ventures[0][PATHFINDER] = 1;
    sv.ventures[0][RANGER] = 3;
    sv.hands[1] = [1, 0, 2, 0, 3];
    sv.hands[2] = [0, 1, 0, 0, 2];
    sv.hands[3][STONE] = 1;

    sv.apply(&Action::PlayWindfall(GRAIN, STONE)).unwrap();
    assert_state_matches_snapshot(&sv, &vc["after_windfall"], "ventures_after_windfall");

    let advance_to_p0_main = |st: &mut GameState| {
        st.apply(&Action::End).unwrap();
        for _ in 0..3 {
            st.apply(&Action::RollForced(6)).unwrap();
            st.apply(&Action::End).unwrap();
        }
        st.apply(&Action::RollForced(6)).unwrap();
    };

    advance_to_p0_main(&mut sv);
    sv.apply(&Action::PlayHoard(STONE)).unwrap();
    assert_state_matches_snapshot(&sv, &vc["after_hoard"], "ventures_after_hoard");

    advance_to_p0_main(&mut sv);
    sv.apply(&Action::PlayPathfinder).unwrap();
    let pf_edges: Vec<usize> = serde_json::from_value(vc["pf_edges"].clone()).unwrap();
    for e in pf_edges {
        sv.apply(&Action::Trail(e)).unwrap();
    }
    assert_state_matches_snapshot(&sv, &vc["after_pathfinder"], "ventures_after_pathfinder");

    for _ in 0..3 {
        advance_to_p0_main(&mut sv);
        sv.apply(&Action::PlayRanger).unwrap();
        let next_h = (0..sv.board.hex_count()).find(|&x| x != sv.bandit).unwrap();
        let vics = sv.bandit_targets(0, next_h);
        sv.apply(&Action::Bandit {
            hex: next_h,
            victim: vics.first().copied(),
        })
        .unwrap();
    }
    assert_state_matches_snapshot(&sv, &vc["after_patrol"], "ventures_after_patrol");

    // 5. Special building phase (5p)
    let sb = &d["special_building_phase_5p"];
    let mut s5 = GameState::new(5, Some(Seed::from_u64(sb["seed"].as_u64().unwrap()))).unwrap();
    while s5.phase.is_setup() {
        let a = s5.legal_actions(true)[0].clone();
        s5.apply(&a).unwrap();
    }
    s5.apply(&Action::RollForced(2)).unwrap();
    s5.hands[0] = [0, 0, 1, 0, 0];
    s5.hands[1] = [0, 0, 0, 0, 0];
    s5.hands[2] = [1, 1, 0, 0, 0];
    s5.hands[3] = [0, 0, 0, 0, 0];
    s5.hands[4] = [0, 0, 2, 1, 1];
    s5.apply(&Action::End).unwrap();
    assert_state_matches_snapshot(&s5, &sb["after_end_p0"], "special_after_end_p0");

    let p2_trail = sb["p2_trail"].as_u64().unwrap() as usize;
    s5.apply(&Action::Trail(p2_trail)).unwrap();
    assert_state_matches_snapshot(&s5, &sb["after_p2_trail"], "special_after_p2_trail");

    s5.apply(&Action::BuyVenture).unwrap();
    assert_state_matches_snapshot(&s5, &sb["after_p4_venture"], "special_after_p4_venture");

    // 6. Great trail split by opponent village
    let gt = &d["great_trail_split"];
    let mut sg =
        GameState::with_options(GameOptions::new(4).seed(42).layout(Layout::Beginner)).unwrap();
    to_main(&mut sg, 0);
    let path_e: Vec<usize> = serde_json::from_value(gt["before_split"]["path_e"].clone()).unwrap();
    for e in path_e {
        put_trail(&mut sg, 0, e);
    }
    sg.update_longest();
    assert_eq!(
        sg.trail_len[0],
        gt["before_split"]["trail_len_p0"].as_u64().unwrap() as usize
    );
    assert_eq!(
        sg.longest.map_or(-1, |x| x as i64),
        gt["before_split"]["longest"].as_i64().unwrap()
    );
    let split_v = gt["after_split"]["split_v"].as_u64().unwrap() as usize;
    put_village(&mut sg, 1, split_v, false);
    sg.update_longest();
    assert_eq!(
        sg.trail_len[0],
        gt["after_split"]["trail_len_p0"].as_u64().unwrap() as usize
    );
    assert_eq!(
        sg.longest.map_or(-1, |x| x as i64),
        gt["after_split"]["longest"].as_i64().unwrap()
    );
}

// ============================================================================
// 4. Ported tests from tests/test_rules.py
// ============================================================================

#[test]
fn rules_board_topology_and_red_numbers() {
    for seed in 0..20u64 {
        let b = Board::from_seed(seed);
        assert_eq!(
            (b.hex_count(), b.vertex_count(), b.edge_count()),
            (19, 54, 72)
        );
        let coastal = (0..b.edge_count())
            .filter(|&e| b.edge_hexes[e].len() == 1)
            .count();
        assert_eq!(coastal, 30);
        for v in 0..b.vertex_count() {
            assert!(matches!(b.vertex_neighbors[v].len(), 2 | 3));
            assert!(matches!(b.vertex_hexes[v].len(), 1..=3));
        }
        assert_eq!(b.docks.len(), 9);
        assert_eq!(b.vertex_dock.iter().filter(|d| d.is_some()).count(), 18);
        assert_eq!(b.hex_resource.iter().filter(|&&r| r == BADLANDS).count(), 1);
        assert_eq!(b.hex_number[b.badlands], 0);
    }
    for seed in 0..50u64 {
        let b = Board::from_seed(seed);
        for h in 0..b.hex_count() {
            if matches!(b.hex_number[h], 6 | 8) {
                for &n in &b.hex_neighbors[h] {
                    assert!(!matches!(b.hex_number[n], 6 | 8));
                }
            }
        }
    }
}

#[test]
fn rules_setup_snake_starting_resources_and_distance_rule() {
    let mut s = GameState::new(3, Some(Seed::from_u64(1))).unwrap();
    let mut order = Vec::new();
    while s.phase.is_setup() {
        let p = s.actor();
        if s.phase == Phase::SetupSettle {
            order.push(p);
            let v = s.legal_villages(p, true)[0];
            s.apply(&Action::Settle(v)).unwrap();
        } else {
            let e = s.legal_setup_trails(p)[0];
            s.apply(&Action::Trail(e)).unwrap();
        }
    }
    assert_eq!(order, vec![0, 1, 2, 2, 1, 0]);
    assert_eq!(s.phase, Phase::PreRoll);
    assert_eq!(s.current, 0);
    for p in 0..3 {
        let second = s.villages[p][1];
        let expected = s.board.vertex_hexes[second]
            .iter()
            .filter(|&&h| s.board.hex_resource[h] != BADLANDS)
            .count() as i32;
        assert_eq!(s.hand_size(p), expected);
    }

    // Distance rule
    let mut s2 = GameState::new(3, Some(Seed::from_u64(1))).unwrap();
    let v = 20;
    s2.apply(&Action::Settle(v)).unwrap();
    let e = s2.legal_setup_trails(0)[0];
    s2.apply(&Action::Trail(e)).unwrap();
    for &w in &s2.board.vertex_neighbors[v].clone() {
        assert!(s2.apply(&Action::Settle(w)).is_err());
    }
}

#[test]
fn rules_building_and_bank_ratios() {
    let mut s = GameState::new(3, Some(Seed::from_u64(3))).unwrap();
    to_main(&mut s, 0);
    let b = s.board.clone();

    // Trail connectivity and opponent blocking
    put_village(&mut s, 0, 20, false);
    let e1 = b.vertex_edges[20][0];
    s.hands[0] = [5, 5, 0, 0, 0];
    let legal = s.legal_trails(0);
    let far = (0..b.edge_count()).find(|e| !legal.contains(e)).unwrap();
    assert!(s.apply(&Action::Trail(far)).is_err());
    s.apply(&Action::Trail(e1)).unwrap();
    assert_eq!(s.hands[0], [4, 4, 0, 0, 0]);
    let (a, c) = b.edge_vertices[e1];
    let tip = if a == 20 { c } else { a };
    put_village(&mut s, 1, tip, false);
    for &e in &b.vertex_edges[tip] {
        if e != e1 {
            assert!(!s.legal_trails(0).contains(&e));
        }
    }

    // Village needs trail and cost
    let mut s = GameState::new(3, Some(Seed::from_u64(3))).unwrap();
    to_main(&mut s, 0);
    let b = s.board.clone();
    put_village(&mut s, 0, 20, false);
    let path = path_edges(&b, 20, 2);
    for &e in &path {
        put_trail(&mut s, 0, e);
    }
    let (a, c) = b.edge_vertices[path[1]];
    let (pa, pc) = b.edge_vertices[path[0]];
    let end = if a != pa && a != pc { a } else { c };
    assert!(s.legal_villages(0, false).contains(&end));
    assert!(s.apply(&Action::Settle(end)).is_err());
    s.hands[0] = COST_VILLAGE;
    s.apply(&Action::Settle(end)).unwrap();
    assert_eq!(s.fame(0), 2);
    assert_eq!(s.hand_size(0), 0);

    // Town upgrade
    let mut s = GameState::new(3, Some(Seed::from_u64(3))).unwrap();
    to_main(&mut s, 0);
    put_village(&mut s, 0, 20, false);
    s.hands[0] = [0, 0, 0, 2, 3];
    s.apply(&Action::Town(20)).unwrap();
    assert_eq!(s.fame(0), 2);
    assert!(s.towns[0].contains(&20));
    assert!(!s.villages[0].contains(&20));

    // Bank trade ratios
    let mut s = GameState::new(3, Some(Seed::from_u64(3))).unwrap();
    to_main(&mut s, 0);
    let b = s.board.clone();
    assert_eq!(s.trade_ratio(0, TIMBER), 4);
    let any_v = (0..b.vertex_count())
        .find(|&v| b.vertex_dock[v] == Some(DockKind::Any))
        .unwrap();
    put_village(&mut s, 0, any_v, false);
    assert_eq!(s.trade_ratio(0, TIMBER), 3);
    let res_v = (0..b.vertex_count())
        .find(|&v| matches!(b.vertex_dock[v], Some(DockKind::Resource(_))))
        .unwrap();
    let DockKind::Resource(r) = b.vertex_dock[res_v].unwrap() else {
        unreachable!()
    };
    put_village(&mut s, 0, res_v, false);
    assert_eq!(s.trade_ratio(0, r), 2);
    s.hands[0][r] = 2;
    let other = (r + 1) % 5;
    s.apply(&Action::Bank {
        give: r,
        get: other,
    })
    .unwrap();
    assert_eq!(s.hands[0][r], 0);
    assert_eq!(s.hands[0][other], 1);
}

#[test]
fn rules_longest_road_award_break_and_cycle() {
    let mut s = GameState::new(3, Some(Seed::from_u64(5))).unwrap();
    to_main(&mut s, 0);
    let b = s.board.clone();
    put_village(&mut s, 0, 0, false);
    let path = path_edges(&b, 0, 6);
    assert_eq!(path.len(), 6);
    s.hands[0] = [6, 6, 0, 0, 0];
    for &e in &path[..5] {
        s.apply(&Action::Trail(e)).unwrap();
    }
    assert_eq!(s.trail_len[0], 5);
    assert_eq!(s.longest, Some(0));
    assert_eq!(s.fame(0), 3);

    let (a, c) = b.edge_vertices[path[2]];
    let (n1, n2) = b.edge_vertices[path[3]];
    let mid = if c == n1 || c == n2 { c } else { a };
    put_village(&mut s, 1, mid, false);
    s.update_longest();
    assert!(s.trail_len[0] < 5);
    assert_eq!(s.longest, None);

    // 6-edge cycle around hex 9
    let mut sc = GameState::new(3, Some(Seed::from_u64(5))).unwrap();
    let vs = sc.board.hex_vertices[9];
    for i in 0..6 {
        let e = sc.board.edge_between(vs[i], vs[(i + 1) % 6]).unwrap();
        put_trail(&mut sc, 0, e);
    }
    assert_eq!(great_trail(&sc, 0), 6);
}

#[test]
fn rules_dice_production_shortage_seven_discard_bandit_steal() {
    let mut s = GameState::new(3, Some(Seed::from_u64(9))).unwrap();
    let b = s.board.clone();
    let h = (0..b.hex_count())
        .find(|&i| b.hex_number[i] != 0 && i != s.bandit)
        .unwrap();
    let r = b.hex_resource[h];
    put_village(&mut s, 0, b.hex_vertices[h][0], true);
    put_village(&mut s, 1, b.hex_vertices[h][3], false);
    s.phase = Phase::PreRoll;
    s.apply(&Action::RollForced(b.hex_number[h])).unwrap();
    assert!(s.hands[0][r] >= 2);
    assert!(s.hands[1][r] >= 1);

    // Bandit blocks production
    s.hands = vec![[0; 5]; 3];
    s.bandit = h;
    s.phase = Phase::PreRoll;
    s.apply(&Action::RollForced(b.hex_number[h])).unwrap();
    assert_eq!(s.hands[0][r], 0);

    // Bank shortage with two takers -> nobody receives
    s.bandit = b.badlands;
    s.bank[r] = 2;
    s.phase = Phase::PreRoll;
    let before: Vec<i32> = (0..3).map(|q| s.hands[q][r]).collect();
    s.apply(&Action::RollForced(b.hex_number[h])).unwrap();
    let other_hexes = (0..b.hex_count())
        .any(|x| b.hex_number[x] == b.hex_number[h] && x != h && b.hex_resource[x] == r);
    if !other_hexes {
        let after: Vec<i32> = (0..3).map(|q| s.hands[q][r]).collect();
        assert_eq!(after, before);
    }

    // Seven -> discard -> bandit -> steal
    let mut s = GameState::new(3, Some(Seed::from_u64(9))).unwrap();
    let b = s.board.clone();
    to_main(&mut s, 0);
    let h = (0..b.hex_count()).find(|&i| i != s.bandit).unwrap();
    put_village(&mut s, 1, b.hex_vertices[h][0], false);
    s.hands[0] = [2, 2, 2, 2, 2];
    s.hands[1] = [1, 0, 0, 0, 0];
    s.hands[2] = [3, 3, 1, 0, 0];
    s.phase = Phase::PreRoll;
    s.apply(&Action::RollForced(7)).unwrap();
    assert_eq!(s.phase, Phase::Discard);
    assert_eq!(s.discards.get(&0), Some(&5));
    assert_eq!(s.discards.len(), 1);
    assert!(s.apply(&Action::Discard([1, 1, 1, 1, 0])).is_err());
    s.apply(&Action::Discard([1, 1, 1, 1, 1])).unwrap();
    assert_eq!(s.phase, Phase::Bandit);
    let cur_bandit = s.bandit;
    assert!(
        s.apply(&Action::Bandit {
            hex: cur_bandit,
            victim: None
        })
        .is_err()
    );
    s.apply(&Action::Bandit {
        hex: h,
        victim: Some(1),
    })
    .unwrap();
    assert_eq!(s.bandit, h);
    assert_eq!(s.hands[1], [0, 0, 0, 0, 0]);
    assert_eq!(s.hands[0][TIMBER], 2);
    assert_eq!(s.phase, Phase::Main);
}

#[test]
fn rules_ventures_and_win() {
    // Cannot play card bought this turn
    let mut s = GameState::new(3, Some(Seed::from_u64(11))).unwrap();
    to_main(&mut s, 0);
    s.deck = Some(vec![RANGER]);
    s.hands[0] = [0, 0, 1, 1, 1];
    s.apply(&Action::BuyVenture).unwrap();
    assert_eq!(s.new_ventures[0][RANGER], 1);
    assert!(s.apply(&Action::PlayRanger).is_err());
    s.apply(&Action::End).unwrap();
    assert_eq!(s.ventures[0][RANGER], 1);

    // One venture per turn + hoard + windfall
    let mut s = GameState::new(3, Some(Seed::from_u64(11))).unwrap();
    to_main(&mut s, 0);
    s.ventures[0][HOARD] = 1;
    s.ventures[0][WINDFALL] = 1;
    s.hands[1] = [0, 0, 0, 0, 3];
    s.hands[2] = [0, 0, 0, 0, 2];
    s.apply(&Action::PlayHoard(STONE)).unwrap();
    assert_eq!(s.hands[0][STONE], 5);
    assert_eq!(s.hands[1][STONE] + s.hands[2][STONE], 0);
    assert!(s.apply(&Action::PlayWindfall(TIMBER, CLAY)).is_err());
    s.venture_played = false;
    s.apply(&Action::PlayWindfall(TIMBER, CLAY)).unwrap();
    assert_eq!(s.hands[0][TIMBER] + s.hands[0][CLAY], 2);

    // Largest patrol & landmarks
    let mut s = GameState::new(3, Some(Seed::from_u64(11))).unwrap();
    to_main(&mut s, 0);
    for _ in 0..3 {
        s.ventures[0][RANGER] += 1;
        s.venture_played = false;
        s.apply(&Action::PlayRanger).unwrap();
        assert_eq!(s.phase, Phase::Bandit);
        let h = (0..s.board.hex_count()).find(|&i| i != s.bandit).unwrap();
        let vics = s.bandit_targets(0, h);
        s.apply(&Action::Bandit {
            hex: h,
            victim: vics.first().copied(),
        })
        .unwrap();
    }
    assert_eq!(s.patrol, Some(0));
    assert_eq!(s.fame(0), 2);
    s.ventures[0][LANDMARK] = 2;
    assert_eq!(s.fame(0), 4);
    assert_eq!(s.public_fame(0), 2);

    // Free trails (Pathfinder)
    let mut s = GameState::new(3, Some(Seed::from_u64(11))).unwrap();
    to_main(&mut s, 0);
    put_village(&mut s, 0, 20, false);
    s.ventures[0][PATHFINDER] = 1;
    s.apply(&Action::PlayPathfinder).unwrap();
    assert_eq!(s.phase, Phase::FreeTrails);
    let e1 = s.legal_trails(0)[0];
    s.apply(&Action::Trail(e1)).unwrap();
    let e2 = s.legal_trails(0)[0];
    s.apply(&Action::Trail(e2)).unwrap();
    assert_eq!(s.phase, Phase::Main);
    assert_eq!(s.trails[0].len(), 2);
    assert_eq!(s.hand_size(0), 0);

    // Win on own turn
    let mut s = GameState::new(3, Some(Seed::from_u64(11))).unwrap();
    to_main(&mut s, 0);
    for v in [0, 2, 9, 20, 30] {
        put_village(&mut s, 0, v, false);
    }
    s.ventures[0][LANDMARK] = 4;
    s.hands[0] = [0, 0, 0, 2, 3];
    s.apply(&Action::Town(0)).unwrap();
    assert_eq!(s.phase, Phase::Over);
    assert_eq!(s.winner, Some(0));
}

#[test]
fn rules_trades_and_clones_and_constants() {
    let mut s = GameState::new(3, Some(Seed::from_u64(2))).unwrap();
    to_main(&mut s, 0);
    s.hands[0] = [2, 0, 0, 0, 0];
    s.hands[1] = [0, 0, 0, 0, 1];
    s.apply(&Action::Trade {
        partner: 1,
        give: [2, 0, 0, 0, 0],
        get: [0, 0, 0, 0, 1],
    })
    .unwrap();
    assert_eq!(s.hands[0], [0, 0, 0, 0, 1]);
    assert_eq!(s.hands[1], [2, 0, 0, 0, 0]);

    // Invalid trades rejected
    let mut s = GameState::new(3, Some(Seed::from_u64(2))).unwrap();
    to_main(&mut s, 0);
    s.hands[0] = [2, 0, 0, 0, 0];
    s.hands[1] = [0, 0, 0, 0, 1];
    for (partner, give, get) in [
        (1, [-3, 0, 0, 0, 0], [0, 0, 0, 0, 0]),
        (1, [1, 0, 0, 0, 0], [0, 0, 0, 0, 0]),
        (0, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1]),
        (5, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1]),
    ] {
        assert!(s.apply(&Action::Trade { partner, give, get }).is_err());
    }
    assert_eq!(s.hands[0], [2, 0, 0, 0, 0]);

    // Sim clone independence & deck hiding
    let mut s = GameState::new(3, Some(Seed::from_u64(4))).unwrap();
    to_main(&mut s, 0);
    s.hands[0] = [0, 0, 1, 1, 1];
    let mut t = s.clone_sim();
    assert!(t.deck.is_none());
    t.apply(&Action::BuyVenture).unwrap();
    assert_eq!(s.hands[0], [0, 0, 1, 1, 1]);
    assert_eq!(s.deck.as_ref().unwrap().len(), 25);
    assert_eq!(t.deck_size(), 24);

    // parse_res & fmt_cards
    assert_eq!(parse_res("t"), Some(TIMBER));
    assert_eq!(parse_res("Timber,"), Some(TIMBER));
    assert_eq!(parse_res("sto"), Some(STONE));
    assert_eq!(parse_res("banana"), None);
    assert_eq!(fmt_cards(&[2, 0, 0, 0, 1]), "2 timber, 1 stone");
    assert_eq!(fmt_cards(&[0; 5]), "nothing");
}

#[test]
fn rules_chance_legacy_seeds_luck_and_hidden_info() {
    // Old seeds deal what they dealt
    let mut s = GameState::new(4, Some(Seed::from_u64(1234))).unwrap();
    assert_eq!(
        s.board.hex_number,
        vec![3, 9, 11, 0, 4, 8, 4, 5, 9, 10, 11, 8, 6, 3, 6, 10, 2, 12, 5]
    );
    assert_eq!(
        &s.board.docks[..3],
        &[
            (32, DockKind::Resource(3)),
            (61, DockKind::Resource(2)),
            (70, DockKind::Any)
        ]
    );
    assert_eq!(&s.deck.as_ref().unwrap()[..6], &[0, 3, 0, 0, 1, 1]);
    let mut rolls = Vec::new();
    for _ in 0..8 {
        s.phase = Phase::PreRoll;
        s.apply(&Action::Roll).unwrap();
        rolls.push(s.last_roll.unwrap().2);
    }
    assert_eq!(rolls, vec![9, 4, 5, 10, 8, 11, 5, 6]);
    let s6 = GameState::new(6, Some(Seed::from_u64(99))).unwrap();
    assert_eq!(
        &s6.board.hex_number[..10],
        &[5, 4, 6, 10, 8, 5, 11, 4, 9, 10]
    );
    let big = Seed::from_u64(1u64 << 40);
    let s6_a = GameState::new(6, Some(big.clone())).unwrap();
    let s6_b = GameState::new(6, Some(big)).unwrap();
    assert_eq!(s6_a.board.hex_number, s6_b.board.hex_number);
    assert!(!s6_a.board.uniform);

    // New seeds deal fair boards
    for n in [4, 6] {
        for _ in 0..10 {
            let s = GameState::with_options(
                GameOptions::new(n).seed(new_seed()).luck(SharedLuck::new()),
            )
            .unwrap();
            assert!(s.board.fair_numbers(&s.board.hex_number));
        }
    }

    // Dice come from luck, not seed
    let seed = new_seed();
    let mut g0 = GameState::with_options(
        GameOptions::new(3)
            .seed(seed.clone())
            .luck(SharedLuck::new()),
    )
    .unwrap();
    let mut g1 =
        GameState::with_options(GameOptions::new(3).seed(seed).luck(SharedLuck::new())).unwrap();
    assert_eq!(g0.board.hex_number, g1.board.hex_number);
    let mut r0 = Vec::new();
    let mut r1 = Vec::new();
    for _ in 0..20 {
        g0.phase = Phase::PreRoll;
        g0.apply(&Action::Roll).unwrap();
        r0.push((g0.last_roll.unwrap().0, g0.last_roll.unwrap().1));
        g1.phase = Phase::PreRoll;
        g1.apply(&Action::Roll).unwrap();
        r1.push((g1.last_roll.unwrap().0, g1.last_roll.unwrap().1));
    }
    assert_eq!(g0.luck.as_ref().unwrap().len(LuckStream::Dice), 40);
    assert_ne!(r0, r1);

    // Undo gets the same dice, card, and steal again (SharedLuck!)
    let mut su =
        GameState::with_options(GameOptions::new(3).seed(new_seed()).luck(SharedLuck::new()))
            .unwrap();
    to_main(&mut su, 0);
    su.hands[0] = [0, 0, 3, 3, 3];
    su.hands[1] = [2, 2, 1, 0, 0];
    let before = su.clone_full();
    let mut outcomes = Vec::new();
    for mut t in [su.clone_full(), before.clone_full()] {
        t.apply(&Action::BuyVenture).unwrap();
        t.phase = Phase::PreRoll;
        t.apply(&Action::Roll).unwrap();
        t.steal(0, 1);
        outcomes.push((t.new_ventures[0], t.last_roll, t.hands[0]));
    }
    assert_eq!(outcomes[0], outcomes[1]);
    assert_eq!(su.luck.as_ref().unwrap().len(LuckStream::Deck), 1);

    // Balanced game with Luck deals every combination once per bag
    let mut sb = GameState::with_options(
        GameOptions::new(3)
            .dice(DiceMode::Balanced)
            .luck(SharedLuck::new()),
    )
    .unwrap();
    let mut seen = HashSet::new();
    for _ in 0..24 {
        sb.phase = Phase::PreRoll;
        sb.apply(&Action::Roll).unwrap();
        let (d1, d2, _) = sb.last_roll.unwrap();
        seen.insert((d1.unwrap(), d2.unwrap()));
    }
    assert_eq!(seen.len(), 24);

    // Steal is hidden from bystanders + sim_view uses belief
    let mut sh = GameState::new(3, Some(Seed::from_u64(9))).unwrap();
    let b = sh.board.clone();
    to_main(&mut sh, 1);
    let h = (0..b.hex_count()).find(|&i| i != sh.bandit).unwrap();
    put_village(&mut sh, 2, b.hex_vertices[h][0], false);
    sh.hands[2] = [1, 0, 0, 0, 1];
    let exact: Vec<Vec<[f64; 5]>> = (0..3)
        .map(|_| (0..3).map(|q| sh.hands[q].map(|x| x as f64)).collect())
        .collect();
    sh.belief = Some(exact);
    sh.phase = Phase::Bandit;
    sh.bandit_return = Phase::Main;
    sh.apply(&Action::Bandit {
        hex: h,
        victim: Some(2),
    })
    .unwrap();
    let stolen = if sh.hands[1][0] > 0 { 0 } else { 4 };
    let bel = sh.belief.as_ref().unwrap();
    assert_eq!(bel[1][2], sh.hands[2].map(|x| x as f64));
    assert!((bel[2][1][stolen] - 1.0).abs() < 1e-9);
    assert!((bel[0][2][0] - 0.5).abs() < 1e-9);
    assert!((bel[0][2][4] - 0.5).abs() < 1e-9);
    assert!((bel[0][1][0] + bel[0][1][4] - 1.0).abs() < 1e-9);

    let view = sh.sim_view(0);
    assert_eq!(view.hand_f64(1), bel[0][1]);
    assert_eq!(view.hand_f64(0), sh.hands[0].map(|x| x as f64));
}

// ============================================================================
// 5. Ported tests from tests/test_options.py
// ============================================================================

#[test]
fn options_large_board_beginner_balanced_and_special_build() {
    // Large board topology & fair numbers
    for seed in 0..12u64 {
        let s = Seed::from_u64(seed);
        let b = Board::new(Some(&s), true, Layout::Random, false);
        assert_eq!(
            (b.hex_count(), b.vertex_count(), b.edge_count()),
            (30, 80, 109)
        );
        let mut got_tiles = b.hex_resource.clone();
        got_tiles.sort_unstable();
        let mut exp_tiles = LARGE_TILE_BAG.to_vec();
        exp_tiles.sort_unstable();
        assert_eq!(got_tiles, exp_tiles);
        let mut got_nums: Vec<u8> = b.hex_number.iter().copied().filter(|&n| n != 0).collect();
        got_nums.sort_unstable();
        let mut exp_nums = LARGE_NUMBER_BAG.to_vec();
        exp_nums.sort_unstable();
        assert_eq!(got_nums, exp_nums);
        assert_eq!(b.badlands_hexes.len(), 2);
        assert!(b.fair_numbers(&b.hex_number));
        assert_eq!(b.docks.len(), 11);
        assert_eq!(
            b.docks.iter().filter(|&&(_, k)| k == DockKind::Any).count(),
            5
        );
        let dock_edges: HashSet<usize> = b.docks.iter().map(|&(e, _)| e).collect();
        assert_eq!(dock_edges.len(), 11);
        assert_eq!(b.vertex_dock.iter().filter(|d| d.is_some()).count(), 22);
        let labels: Vec<String> = (0..b.hex_count()).map(|h| b.hex_label(h)).collect();
        let uniq: HashSet<&String> = labels.iter().collect();
        assert_eq!(uniq.len(), 30);
        for (h, lbl) in labels.iter().enumerate() {
            assert_eq!(b.hex_from_label(&lbl.to_lowercase()), Some(h));
        }
    }

    // Beginner board fixed map & exact dock hexes
    let s1 = Seed::from_u64(1);
    let s99 = Seed::from_u64(99);
    let ba = Board::new(Some(&s1), false, Layout::Beginner, false);
    let bb = Board::new(Some(&s99), false, Layout::Beginner, false);
    assert_eq!(
        ba.hex_resource,
        BEGINNER_TILES.iter().map(|&(t, _)| t).collect::<Vec<_>>()
    );
    assert_eq!(
        ba.hex_number,
        BEGINNER_TILES.iter().map(|&(_, n)| n).collect::<Vec<_>>()
    );
    assert_eq!(ba.docks, bb.docks);
    assert_eq!(ba.hex_resource[9], BADLANDS);
    assert!(ba.fair_numbers(&ba.hex_number));
    let by: Vec<(usize, DockKind)> = ba
        .docks
        .iter()
        .map(|&(e, k)| (ba.edge_hexes[e][0], k))
        .collect();
    assert_eq!(
        by,
        vec![
            (0, DockKind::Any),
            (1, DockKind::Resource(GRAIN)),
            (6, DockKind::Resource(STONE)),
            (11, DockKind::Any),
            (15, DockKind::Resource(WOOL)),
            (18, DockKind::Any),
            (16, DockKind::Any),
            (12, DockKind::Resource(CLAY)),
            (3, DockKind::Resource(TIMBER)),
        ]
    );

    // Balanced dice: each combination once per deck & deterministic from seed
    let roll_n = |s: &mut GameState, n: usize| -> Vec<(u8, u8, u8)> {
        let mut out = Vec::new();
        for _ in 0..n {
            s.phase = Phase::PreRoll;
            s.hands = vec![[0; 5]; s.n];
            s.apply(&Action::Roll).unwrap();
            let (d1, d2, t) = s.last_roll.unwrap();
            out.push((d1.unwrap(), d2.unwrap(), t));
        }
        out
    };
    let mut s_bal =
        GameState::with_options(GameOptions::new(4).seed(3).dice(DiceMode::Balanced)).unwrap();
    let first = roll_n(&mut s_bal, 24);
    let pairs: HashSet<(u8, u8)> = first.iter().map(|&(a, b, _)| (a, b)).collect();
    assert_eq!(pairs.len(), 24);
    assert!(first.iter().all(|&(a, b, t)| a + b == t));

    let mut s_a =
        GameState::with_options(GameOptions::new(3).seed(8).dice(DiceMode::Balanced)).unwrap();
    let mut s_b =
        GameState::with_options(GameOptions::new(3).seed(8).dice(DiceMode::Balanced)).unwrap();
    let mut s_rnd = GameState::new(3, Some(Seed::from_u64(8))).unwrap();
    let ra = roll_n(&mut s_a, 60);
    let rb = roll_n(&mut s_b, 60);
    let rr = roll_n(&mut s_rnd, 60);
    assert_eq!(ra, rb);
    assert_ne!(ra, rr);

    // Bad options refused
    assert!(GameState::new(7, Some(Seed::from_u64(1))).is_err());
    assert!(GameState::new(1, Some(Seed::from_u64(1))).is_err());
    assert!("loaded".parse::<DiceMode>().is_err());

    // 6-player supplies
    let s6 = GameState::new(6, Some(Seed::from_u64(2))).unwrap();
    assert_eq!(s6.bank, [24; 5]);
    assert_eq!(s6.deck_size(), 34);
    assert_eq!(
        s6.deck
            .as_ref()
            .unwrap()
            .iter()
            .filter(|&&c| c == RANGER)
            .count(),
        20
    );
    assert!(s6.special_build && s6.board.large);
    assert!(
        !GameState::new(4, Some(Seed::from_u64(2)))
            .unwrap()
            .special_build
    );

    // Special building phase + passing
    let mut s5 = GameState::new(5, Some(Seed::from_u64(6))).unwrap();
    to_main(&mut s5, 0);
    s5.hands[2] = [0, 0, 1, 1, 1];
    s5.hands[3] = [3, 0, 0, 0, 0];
    s5.apply(&Action::End).unwrap();
    assert_eq!(s5.phase, Phase::Special);
    assert_eq!(s5.actor(), 2);
    let kinds: HashSet<&str> = s5.legal_actions(true).iter().map(Action::kind).collect();
    assert_eq!(kinds, HashSet::from(["buy_venture", "end"]));
    assert!(s5.apply(&Action::Bank { give: 2, get: 0 }).is_err());
    assert!(s5.apply(&Action::PlayRanger).is_err());
    s5.apply(&Action::BuyVenture).unwrap();
    assert_eq!((s5.phase, s5.current, s5.turn), (Phase::PreRoll, 1, 2));
    assert_eq!(s5.new_ventures[2].iter().sum::<i32>(), 1);
    s5.phase = Phase::Main;
    s5.apply(&Action::End).unwrap();
    assert_eq!((s5.phase, s5.current), (Phase::PreRoll, 2));
    assert_eq!(s5.ventures[2].iter().sum::<i32>(), 1);
    assert_eq!(s5.new_ventures[2].iter().sum::<i32>(), 0);

    // Passing in special building phase
    let mut sp = GameState::new(5, Some(Seed::from_u64(6))).unwrap();
    to_main(&mut sp, 4);
    for q in [0, 1] {
        sp.hands[q] = [1, 1, 0, 0, 0];
        let v = 10 + 20 * q;
        put_village(&mut sp, q, v, false);
    }
    sp.apply(&Action::End).unwrap();
    assert_eq!((sp.phase, sp.actor()), (Phase::Special, 0));
    sp.apply(&Action::End).unwrap();
    assert_eq!((sp.phase, sp.actor()), (Phase::Special, 1));
    let e = sp.legal_trails(1)[0];
    sp.apply(&Action::Trail(e)).unwrap();
    assert_eq!((sp.phase, sp.current), (Phase::PreRoll, 0));
}

// ============================================================================
// 6. Ported tests from tests/test_record.py (Record & Store)
// ============================================================================

#[test]
fn record_partial_replay_copy_truncate_and_validation() {
    let mut rec = Record::new(
        new_seed(),
        bot_seats(3),
        RecordOptions {
            dice: DiceMode::Balanced,
            layout: Layout::Beginner,
            ..RecordOptions::default()
        },
        Map::new(),
        true,
    );
    let mut s = rec.new_state().unwrap();
    while s.phase.is_setup() {
        let a = s.legal_actions(true)[0].clone();
        rec.act(&mut s, &a, Some("opening".to_string())).unwrap();
    }
    rec.mark(0, "turn 1".to_string(), Some(json!({"k": 1})));
    rec.note(&mut s, "info", None, "test note", Some("why".to_string()));
    for _ in 0..3 {
        rec.act(&mut s, &Action::Roll, None).unwrap();
        if s.phase == Phase::Bandit {
            let h = (0..s.board.hex_count()).find(|&x| x != s.bandit).unwrap();
            let v = s.bandit_targets(s.actor(), h).first().copied();
            rec.act(&mut s, &Action::Bandit { hex: h, victim: v }, None)
                .unwrap();
        }
        rec.act(&mut s, &Action::End, None).unwrap();
    }

    // Exact replay + JSON roundtrip
    let rep = rec.replay(None).unwrap();
    assert_eq!(rep.hands, s.hands);
    assert_eq!(rep.turn, s.turn);
    let again = Record::loads(&rec.dumps()).unwrap();
    assert_eq!(again.seed, rec.seed);
    assert_eq!(again.entries, rec.entries);
    let rep2 = again.replay(None).unwrap();
    assert_eq!(rep2.hands, s.hands);

    // Partial replay, copy, and truncate
    let steps = rec.steps();
    let half = steps[steps.len() / 2];
    let mid = rec.replay(Some(half)).unwrap();
    assert!(mid.turn <= s.turn);
    let copied = rec.copy(Some(half)).replay(None).unwrap();
    assert_eq!(copied.hands, mid.hands);
    assert_eq!(copied.turn, mid.turn);

    rec.reviews = vec![
        json!({"at": 3, "seat": 0}),
        json!({"at": half + 1, "seat": 0}),
    ];
    rec.truncate(half);
    assert_eq!(rec.entries.len(), half);
    assert_eq!(rec.reviews, vec![json!({"at": 3, "seat": 0})]);

    // Bad files refused with exact error messages
    assert!(
        Record::loads("{}")
            .unwrap_err()
            .to_string()
            .contains("not a Hexfield game file")
    );
    assert!(
        Record::loads("[1, 2]")
            .unwrap_err()
            .to_string()
            .contains("not a Hexfield game file")
    );
    let seats_json = serde_json::to_string(&bot_seats(3)).unwrap();
    let err_old = Record::loads(&format!(
        r#"{{"version":1,"seed":3,"seats":{seats_json},"entries":[]}}"#
    ))
    .unwrap_err()
    .to_string();
    assert!(err_old.contains("older version of Hexfield"));
    assert!(err_old.contains("format 1"));
    assert!(err_old.contains("formats 2 to 3"));

    let err_new = Record::loads(&format!(
        r#"{{"version":99,"seed":3,"seats":{seats_json},"entries":[]}}"#
    ))
    .unwrap_err()
    .to_string();
    assert!(err_new.contains("newer version"));

    let err_lost = Record::loads(&format!(r#"{{"version":3,"seed":1,"seats":{seats_json}}}"#))
        .unwrap_err()
        .to_string();
    assert!(err_lost.contains("lost its dice"));

    let err_seats = Record::loads(r#"{"version":2,"seed":1,"seats":[]}"#)
        .unwrap_err()
        .to_string();
    assert!(err_seats.contains("bad seat list"));

    let err_opt = Record::loads(&format!(
        r#"{{"version":2,"seed":1,"seats":{seats_json},"options":{{"dice":"loaded"}}}}"#
    ))
    .unwrap_err()
    .to_string();
    assert!(err_opt.contains("unknown game option"));
}

#[test]
fn store_save_load_list_delete_versions_users_and_stats() {
    let home = temp_home("store");

    // 1. Save, load, list, delete with a 129-bit seed
    let big_seed = Seed::from_decimal_str("340282366920938463463374607436063178751").unwrap();
    let mut meta = Map::new();
    meta.insert("mode".to_string(), json!("solo"));
    let mut rec = Record::new(
        big_seed.clone(),
        bot_seats(3),
        RecordOptions::default(),
        meta,
        true,
    );
    rec.entries.push(Entry::Action {
        action: Action::Settle(0),
        why: None,
    });
    let gid = store::new_id();
    let mut live = Map::new();
    live.insert("note".to_string(), json!("x"));
    store::save_in(&home, &gid, &mut rec, "", &live).unwrap();

    let (back, back_live) = store::load_in(&home, &gid, "").unwrap();
    assert_eq!(back.seed, big_seed);
    assert_eq!(back.entries, rec.entries);
    assert_eq!(back_live.get("note"), Some(&json!("x")));

    let games = store::list_games_in(&home, 60, "").unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].id, gid);
    assert_eq!(games[0].moves, 1);
    assert_eq!(games[0].seed, None); // unfinished game hides seed
    assert!(!home.join("games").join(format!("{gid}.json.tmp")).exists());

    assert!(store::delete_in(&home, &gid, "").unwrap());
    assert!(!store::delete_in(&home, &gid, "").unwrap());
    assert!(store::load_in(&home, &gid, "").is_err());

    // 2. Bad ids cannot leave games folder
    for bad in ["../../etc/passwd", "x", "", "20260101-000000-zzzzzz", "a/b"] {
        assert!(store::load_in(&home, bad, "").is_err());
    }

    // 3. Broken file does not break listing
    let broken_id = store::new_id();
    fs::write(
        store::games_dir_in(&home, "")
            .unwrap()
            .join(format!("{broken_id}.json")),
        "{not json",
    )
    .unwrap();
    let listed = store::list_games_in(&home, 60, "").unwrap();
    assert!(!listed.iter().any(|g| g.id == broken_id));
    store::delete_in(&home, &broken_id, "").unwrap();

    // 4. Other version counted and error message matches
    let old_id = store::new_id();
    let old_json = json!({
        "version": 1,
        "seed": 3,
        "seats": bot_seats(3),
        "entries": []
    });
    fs::write(
        store::games_dir_in(&home, "")
            .unwrap()
            .join(format!("{old_id}.json")),
        old_json.to_string(),
    )
    .unwrap();
    assert_eq!(store::other_versions_in(&home, "").unwrap(), 1);
    assert!(
        !store::list_games_in(&home, 60, "")
            .unwrap()
            .iter()
            .any(|g| g.id == old_id)
    );
    let err = store::load_in(&home, &old_id, "").unwrap_err().to_string();
    assert!(err.contains("older version of Hexfield"));
    assert!(err.contains("format 1"));
    assert!(err.contains("formats 2 to 3"));
    store::delete_in(&home, &old_id, "").unwrap();
    assert_eq!(store::other_versions_in(&home, "").unwrap(), 0);

    // 5. User-scoped directory, online_owner, and delete_owner
    let owner = "0123456789abcdef0123456789abcdef";
    let mut online_meta = Map::new();
    online_meta.insert("mode".to_string(), json!("online"));
    let mut online_rec = Record::new(
        Seed::from_u64(5),
        bot_seats(3),
        RecordOptions::default(),
        online_meta,
        true,
    );
    let ogid = store::new_id();
    store::save_in(&home, &ogid, &mut online_rec, owner, &Map::new()).unwrap();
    assert_eq!(store::online_owner_in(&home, &ogid).as_deref(), Some(owner));
    store::delete_owner_in(&home, owner);
    assert_eq!(store::online_owner_in(&home, &ogid), None);

    // 6. Coach review_summary & cross-game stats (and finished game exposes full 129-bit seed!)
    let revs = vec![
        json!({"seat": 0, "phase": "setup_village", "delta": 0.0, "verdict": "best"}),
        json!({"seat": 0, "phase": "main", "delta": 0.6, "verdict": "mistake"}),
        json!({"seat": 0, "phase": "main", "delta": 0.1, "verdict": "good"}),
        json!({"seat": 0, "phase": "main", "kind": "offer", "delta": 0.3, "verdict": "inaccuracy"}),
        json!({"seat": 0, "phase": "main", "delta": 0.0, "verdict": "forced", "forced": true}),
        json!({"seat": 1, "phase": "main", "delta": 2.0, "verdict": "blunder"}),
    ];
    let sm = store::review_summary(&revs, 0).unwrap();
    assert_eq!(sm.decisions, 4);
    assert!((sm.accuracy - 50.0).abs() < 1e-9);
    assert!((sm.lost - 1.0).abs() < 1e-9);
    assert_eq!(sm.groups["building and trading"].n, 2);
    assert_eq!(sm.groups["trade offers"].n, 1);
    assert!(store::review_summary(&[], 0).is_none());

    let mut seats = vec![Seat::human("You")];
    seats.extend(bot_seats(2));
    let mut smeta = Map::new();
    smeta.insert("mode".to_string(), json!("solo"));
    smeta.insert(
        "result".to_string(),
        json!({"winner": 0, "fame": [10, 5, 6], "rounds": 14, "human": 0}),
    );
    smeta.insert("coach".to_string(), serde_json::to_value(&sm).unwrap());
    let mut srec = Record::new(
        big_seed.clone(),
        seats,
        RecordOptions::default(),
        smeta,
        true,
    );
    let sgid = store::new_id();
    store::save_in(&home, &sgid, &mut srec, "", &Map::new()).unwrap();

    // Finished game exposes exact 129-bit seed string in list_games!
    let listed = store::list_games_in(&home, 60, "").unwrap();
    let item = listed.iter().find(|g| g.id == sgid).unwrap();
    assert_eq!(
        item.seed.as_deref(),
        Some("340282366920938463463374607436063178751")
    );

    let st = store::stats_in(&home, 200, "").unwrap();
    assert_eq!(st.won, 1);
    let row = st.games.iter().find(|g| g.id == sgid).unwrap();
    assert!(row.won);
    assert_eq!(row.fame, Some(10));
    assert_eq!(row.rounds, Some(14));
    assert_eq!(row.level.as_deref(), Some("medium"));
    assert_eq!(st.groups["building and trading"].n, 2);

    // Prune keeps newest / drops finished before unfinished
    let mut umeta = Map::new();
    umeta.insert("mode".to_string(), json!("solo"));
    let mut urec = Record::new(
        Seed::from_u64(9),
        bot_seats(3),
        RecordOptions::default(),
        umeta,
        true,
    );
    let ugid = store::new_id();
    store::save_in(&home, &ugid, &mut urec, "", &Map::new()).unwrap();
    let pruned = store::prune_in(&home, 1, "").unwrap();
    assert_eq!(pruned, 1);
    // Finished game was pruned; unfinished game kept!
    assert!(store::load_in(&home, &sgid, "").is_err());
    assert!(store::load_in(&home, &ugid, "").is_ok());

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn rules_extra_edge_cases_fair_dice_deferred_win_and_seed_precision() {
    // 1. Dice fairness via SharedLuck (ported from test_rules.py::test_the_dice_are_fair)
    let mut s = GameState::with_options(GameOptions::new(3).luck(SharedLuck::new())).unwrap();
    for (n, draws) in [(6usize, 60_000usize), (36usize, 72_000usize)] {
        let mut counts = vec![0usize; n];
        for _ in 0..draws {
            counts[s.chance(LuckStream::Dice, n)] += 1;
        }
        let mean = draws as f64 / n as f64;
        let sd = (mean * (1.0 - 1.0 / n as f64)).sqrt();
        for c in counts {
            assert!((c as f64 - mean).abs() < 5.0 * sd);
        }
    }

    // 2. Win only happens on own turn (e.g. reaching 10 fame via Great Trail during another's turn)
    let mut sw = GameState::new(3, Some(Seed::from_u64(5))).unwrap();
    to_main(&mut sw, 1);
    let b = sw.board.clone();
    // Player 0 has 8 fame (4 villages + 4 landmarks) and a 5-trail road, but currently player 1 holds Great Trail with 6
    for v in [0, 2, 9, 20] {
        put_village(&mut sw, 0, v, false);
    }
    sw.ventures[0][LANDMARK] = 4;
    let p0_path = path_edges(&b, 0, 5);
    for &e in &p0_path {
        put_trail(&mut sw, 0, e);
    }
    sw.update_longest();
    assert_eq!(sw.longest, Some(0));
    assert_eq!(sw.fame(0), 10);
    // Still player 1's turn, so player 0 has NOT won yet
    assert_eq!(sw.phase, Phase::Main);
    assert_eq!(sw.winner, None);
    // Player 1 ends, player 2 rolls & ends -> player 0's turn starts and player 0 wins immediately!
    sw.apply(&Action::End).unwrap();
    assert_eq!(sw.winner, None);
    sw.apply(&Action::RollForced(4)).unwrap();
    sw.apply(&Action::End).unwrap();
    assert_eq!(sw.phase, Phase::Over);
    assert_eq!(sw.winner, Some(0));

    // 3. Seed arbitrary precision (256-bit, negative, -0 normalization)
    let huge = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
    let parsed = Seed::from_decimal_str(huge).unwrap();
    assert_eq!(parsed.to_decimal_string(), huge);
    let json_tok = serde_json::to_string(&parsed).unwrap();
    assert_eq!(json_tok, huge);
    let back: Seed = serde_json::from_str(&json_tok).unwrap();
    assert_eq!(back, parsed);
    assert_eq!(Seed::from_decimal_str("-0").unwrap(), Seed::zero());
    assert!(Seed::from_decimal_str("12.34").is_err());

    // 4. Seed::mul_add exact arbitrary-precision arithmetic (0, negative, small, 129-bit+)
    assert_eq!(Seed::zero().mul_add(13, 5), Seed::from_i64(5));
    assert_eq!(Seed::zero().mul_add(13, -5), Seed::from_i64(-5));
    assert_eq!(Seed::from_i64(5).mul_add(0, -5), Seed::from_i64(-5));
    assert_eq!(Seed::from_i64(42).mul_add(13, 5), Seed::from_i64(551));
    assert_eq!(Seed::from_i64(-1).mul_add(13, 5), Seed::from_i64(-8));
    assert_eq!(Seed::from_i64(-1).mul_add(13, 20), Seed::from_i64(7));
    assert_eq!(Seed::from_i64(-1).mul_add(13, 13), Seed::zero());
    assert_eq!(Seed::from_i64(-1).mul_add(13, -5), Seed::from_i64(-18));
    assert_eq!(Seed::from_i64(1).mul_add(13, -20), Seed::from_i64(-7));
    assert_eq!(Seed::from_i64(1).mul_add(13, -13), Seed::zero());
    assert_eq!(Seed::zero().mul_add(1, i64::MIN), Seed::from_i64(i64::MIN));

    // 129-bit seed: (2^128 - 1) + 2^32 = 340282366920938463463374607436063178751
    let s129 = Seed::from_decimal_str("340282366920938463463374607436063178751").unwrap();
    assert_eq!(
        s129.mul_add(13, 5).to_decimal_string(),
        "4423670769972200025023869896668821323768"
    );
    assert_eq!(
        s129.mul_add(31, 3).to_decimal_string(),
        "10548753374549092367364612830517958541284"
    );
    assert_eq!(
        s129.mul_add(7, -10).to_decimal_string(),
        "2381976568446569244243622252052442251247"
    );
    let neg129 = Seed::from_decimal_str("-340282366920938463463374607436063178751").unwrap();
    assert_eq!(
        neg129.mul_add(13, 5).to_decimal_string(),
        "-4423670769972200025023869896668821323758"
    );
    assert_eq!(
        neg129.mul_add(13, -5).to_decimal_string(),
        "-4423670769972200025023869896668821323768"
    );
    // Verify PyRandom parity on derived 129-bit sub-seed matches seat_plans / Python `seed * 13 + 5`
    let sub = s129.mul_add(13, 5);
    assert_eq!(
        PyRandom::from_seed(&sub).getrandbits_u32(32),
        PyRandom::from_seed(
            &Seed::from_decimal_str("4423670769972200025023869896668821323768").unwrap()
        )
        .getrandbits_u32(32)
    );

    // 5. Board::describe_vertex & GameState::ratios & playable
    let sb = Board::new(Some(&Seed::from_u64(1)), false, Layout::Beginner, false);
    let desc = sb.describe_vertex(0);
    assert!(desc.contains("10 stone"));
    assert!(desc.contains("3:1 dock"));
}

#[test]
fn test_store_other_versions_with_incompatible_non_empty_seats() {
    let home = temp_home("other-versions-nonempty-seats");
    let dir = store::games_dir_in(&home, "").unwrap();

    // Format 1 save where `seats` elements omit `kind` and appear both after and before `version`.
    fs::write(
        dir.join("20250101-000001-aaaaaa.json"),
        r#"{"version":1,"seed":42,"seats":[{"name":"Alice"},{"name":"Bot"}],"entries":[]}"#,
    )
    .unwrap();
    // Format 4 future save where `seats` comes BEFORE `version` and `entries` has an incompatible shape.
    fs::write(
        dir.join("20250101-000002-bbbbbb.json"),
        r#"{"seats":[{"name":"Alice","role":"host"}],"entries":{"nested":true},"version":4,"seed":99}"#,
    )
    .unwrap();
    // Valid format 3 save should still list normally.
    let mut rec = Record::new(
        Seed::from_u64(7),
        vec![
            Seat::human("You"),
            Seat::bot("Vera", "hard", "balanced"),
            Seat::bot("Magnus", "hard", "balanced"),
        ],
        RecordOptions::default(),
        Map::new(),
        true,
    );
    store::save_in(&home, "20250101-000003-cccccc", &mut rec, "", &Map::new()).unwrap();

    assert_eq!(store::other_versions_in(&home, "").unwrap(), 2);
    let listed = store::list_games_in(&home, 20, "").unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "20250101-000003-cccccc");
    // Repeat call exercises the cached path as well.
    assert_eq!(store::other_versions_in(&home, "").unwrap(), 2);

    let _ = fs::remove_dir_all(&home);
}

#[test]
fn test_seed_digit_cap_matches_cpython() {
    let ok_4300 = "9".repeat(Seed::MAX_SEED_DIGITS);
    assert!(Seed::from_decimal_str(&ok_4300).is_ok());
    assert!(Seed::from_decimal_str(&format!("-{ok_4300}")).is_ok());
    assert!(Seed::from_decimal_str(&format!("+{ok_4300}")).is_ok());

    let too_long = "9".repeat(Seed::MAX_SEED_DIGITS + 1);
    assert!(Seed::from_decimal_str(&too_long).is_err());
    assert!(Seed::from_decimal_str(&format!("-{too_long}")).is_err());
    assert!(Seed::from_decimal_str(&format!("+{too_long}")).is_err());

    // Record::loads must also reject huge JSON integer seeds without quadratic work.
    let json = format!(
        r#"{{"version":2,"seed":{},"seats":[{{"name":"You","kind":"human"}},{{"name":"Vera","kind":"bot"}},{{"name":"Magnus","kind":"bot"}}]}}"#,
        "9".repeat(10_000)
    );
    assert!(Record::loads(&json).is_err());
}

#[test]
fn test_discard_overflow_and_names_len_validation() {
    let mut s = GameState::with_options(GameOptions::new(3).seed(42)).unwrap();
    s.phase = Phase::Discard;
    s.hands[0] = [4, 4, 0, 0, 0];
    s.discards.insert(0, 4);

    // Must return Err(IllegalAction) instead of panicking or wrapping in i32 addition.
    let err = s
        .apply(&Action::Discard([i32::MAX, 1, 0, 0, 0]))
        .unwrap_err();
    assert!(err.to_string().contains("must discard exactly 4 cards"));

    // Cancelling signed sum `[i32::MAX, -i32::MAX + 4, 0, 0, 0]` sums to 4 in i64
    // and must be rejected for negative / unaffordable counts.
    let err_neg = s
        .apply(&Action::Discard([i32::MAX, -i32::MAX + 4, 0, 0, 0]))
        .unwrap_err();
    assert!(err_neg.to_string().contains("you don't have those cards"));

    // GameState::with_options rejects mismatched names length.
    assert!(
        GameState::with_options(
            GameOptions::new(4)
                .seed(1)
                .names(vec!["A".to_string(), "B".to_string()])
        )
        .is_err()
    );
}

#[test]
fn test_record_rejects_out_of_bounds_mark_seat() {
    let json = r#"{
        "version": 2,
        "seed": 42,
        "seats": [
            {"name": "You", "kind": "human"},
            {"name": "Vera", "kind": "bot"},
            {"name": "Magnus", "kind": "bot"}
        ],
        "entries": [["m", 3, "setup"]]
    }"#;
    let err = Record::loads(json).unwrap_err();
    assert!(err.to_string().contains("mark seat"));
}

#[test]
fn test_seat_plan_rejects_out_of_range_seat_and_counter_uses_hand_f64() {
    use hexfield::ai::AIPlayer;
    use hexfield::match_runner::seat_plan;

    // Seat > total players must fail instead of dropping the human or panicking on AI_NAMES.
    let err = seat_plan(
        5,
        "hard",
        &Seed::from_u64(1),
        Some(7),
        Some("Vera"),
        None,
        "mixed",
    )
    .unwrap_err();
    assert!(err.to_string().contains("seat out of range"));

    // When `belief` is None and `sim_hands` is Some, `counter_offer` must consult `hand_f64`
    // rather than raw `hands[proposer]`.
    let mut s = GameState::with_options(GameOptions::new(3).seed(42)).unwrap();
    s.phase = Phase::Main;
    s.current = 0;
    s.hands[0] = [5, 5, 5, 5, 5]; // true hand has everything
    s.hands[1] = [0, 0, 0, 0, 2]; // responder can afford `get`
    s.belief = None;
    // Hide proposer's resources via sim_hands so proposer appears to hold only 1 timber.
    s.sim_hands = Some(vec![
        [1.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 0.0, 2.0],
        [0.0; 5],
    ]);
    let mut ai = AIPlayer::hard(std::sync::Arc::clone(&s.board), Some(&Seed::from_u64(7)));
    if let Some(c) = ai.counter_offer(&s, 1, 0, [1, 0, 0, 0, 0], [0, 0, 0, 0, 1]) {
        // Proposer's sim_hand has 0 of clay/grain/wool/stone and only 1 timber, so
        // `give` cannot ask proposer for any extra card beyond the initial 1 timber.
        assert_eq!(c.give, [1, 0, 0, 0, 0]);
    }
}

#[test]
fn test_sim_view_idempotent_preserves_masked_hands() {
    let mut s = GameState::with_options(GameOptions::new(3).seed(42)).unwrap();
    s.hands[0] = [2, 1, 0, 0, 0];
    s.hands[1] = [0, 0, 4, 0, 0]; // real hidden opponent hand
    s.hands[2] = [0, 0, 0, 3, 0];
    s.belief = Some(vec![
        vec![
            [2.0, 1.0, 0.0, 0.0, 0.0],
            [0.5, 0.5, 0.5, 0.5, 0.0],
            [0.0, 0.0, 0.0, 0.0, 1.0],
        ],
        vec![[0.0; 5]; 3],
        vec![[0.0; 5]; 3],
    ]);

    let v1 = s.sim_view(0);
    assert!(v1.belief.is_none());
    assert_eq!(v1.hand_f64(0), [2.0, 1.0, 0.0, 0.0, 0.0]);
    assert_eq!(v1.hand_f64(1), [0.5, 0.5, 0.5, 0.5, 0.0]);
    assert_eq!(v1.hand_f64(2), [0.0, 0.0, 0.0, 0.0, 1.0]);

    // Calling sim_view() again on an already-masked view must NOT leak raw `hands`.
    let v2 = v1.sim_view(0);
    assert_eq!(v2.hand_f64(0), v1.hand_f64(0));
    assert_eq!(v2.hand_f64(1), v1.hand_f64(1));
    assert_eq!(v2.hand_f64(2), v1.hand_f64(2));
}

#[test]
fn test_do_bandit_rejects_victim_when_no_targets() {
    let mut s = GameState::with_options(GameOptions::new(3).seed(42)).unwrap();
    s.phase = Phase::Bandit;
    s.bandit_return = Phase::Main;
    s.current = 0;

    let empty_hex = (0..s.board.hex_count())
        .find(|&h| h != s.bandit && s.bandit_targets(0, h).is_empty())
        .expect("empty hex");

    assert!(
        s.apply(&Action::Bandit {
            hex: empty_hex,
            victim: Some(1),
        })
        .is_err()
    );
    assert!(
        s.apply(&Action::Bandit {
            hex: empty_hex,
            victim: Some(999),
        })
        .is_err()
    );
    assert!(
        s.apply(&Action::Bandit {
            hex: empty_hex,
            victim: None,
        })
        .is_ok()
    );
}

#[test]
fn friendly_bandit_protects_low_fame_and_custom_win_fame_roundtrips() {
    // Default RecordOptions omit optional rules for rollback compatibility.
    let def_json = serde_json::to_value(RecordOptions::default()).unwrap();
    assert!(def_json.get("win_fame").is_none());
    assert!(def_json.get("friendly_bandit").is_none());
    assert!(def_json.get("discard_limit").is_none());
    assert!(def_json.get("harbormaster").is_none());

    // Friendly bandit blocks placing on or stealing from any opponent with <= 2 public fame.
    let mut s = GameState::with_options(
        GameOptions::new(3)
            .seed(42)
            .win_fame(8)
            .friendly_bandit(true),
    )
    .unwrap();
    // Place one village for opponent 1 (public fame = 1 <= 2) and three villages for opponent 2 (public fame = 3 > 2).
    let opp1_v = 0usize;
    s.v_owner[opp1_v] = Some(1);
    s.v_level[opp1_v] = 1;
    s.villages[1].push(opp1_v);
    s.hands[1] = [1, 0, 0, 0, 0];

    let mut placed2 = 0usize;
    for v in 0..s.board.vertex_count() {
        if s.v_owner[v].is_none()
            && !s.board.vertex_hexes[v]
                .iter()
                .any(|h| s.board.vertex_hexes[opp1_v].contains(h))
        {
            s.v_owner[v] = Some(2);
            s.v_level[v] = 1;
            s.villages[2].push(v);
            placed2 += 1;
            if placed2 == 3 {
                break;
            }
        }
    }
    s.hands[2] = [0, 1, 0, 0, 0];

    s.phase = Phase::Bandit;
    s.bandit_return = Phase::Main;
    s.current = 0;

    let opp1_hex = s.board.vertex_hexes[opp1_v]
        .iter()
        .copied()
        .find(|&h| h != s.bandit)
        .expect("hex adjacent to opp1");
    let opp2_hex = s.board.vertex_hexes[s.villages[2][0]]
        .iter()
        .copied()
        .find(|&h| h != s.bandit && !s.hex_hits_protected(0, h))
        .expect("hex adjacent to opp2");

    assert!(s.bandit_targets(0, opp1_hex).is_empty());
    assert!(!s.legal_bandit_hexes(0).contains(&opp1_hex));
    assert!(
        s.apply(&Action::Bandit {
            hex: opp1_hex,
            victim: Some(1),
        })
        .is_err()
    );
    assert!(
        s.apply(&Action::Bandit {
            hex: opp1_hex,
            victim: None,
        })
        .is_err()
    );
    assert_eq!(s.bandit_targets(0, opp2_hex), vec![2]);
    assert!(
        s.apply(&Action::Bandit {
            hex: opp2_hex,
            victim: Some(2),
        })
        .is_ok()
    );

    // Custom win_fame = 8 triggers victory at 8 fame on the player's own turn.
    s.phase = Phase::Main;
    s.current = 0;
    s.villages[0] = vec![10, 11, 12];
    s.towns[0] = vec![13, 14];
    // 3 villages + 2 towns = 7 fame; upgrading or gaining 1 more reaches 8.
    assert_eq!(s.fame(0), 7);
    assert_eq!(s.winner, None);
    s.hands[0] = [0, 0, 0, 2, 3];
    let upgrade_v = s.villages[0][0];
    s.v_owner[upgrade_v] = Some(0);
    s.v_level[upgrade_v] = 1;
    s.apply(&Action::Town(upgrade_v)).unwrap();
    assert_eq!(s.fame(0), 8);
    assert_eq!(s.winner, Some(0));
    assert_eq!(s.phase, Phase::Over);

    // Record roundtrip preserves non-default options.
    let rec = Record::new(
        Seed::from_u64(42),
        bot_seats(3),
        RecordOptions {
            dice: DiceMode::Random,
            layout: Layout::Random,
            win_fame: 8,
            friendly_bandit: true,
            discard_limit: 9,
            harbormaster: true,
        },
        Map::new(),
        true,
    );
    let saved = rec.dumps();
    let loaded = Record::loads(&saved).unwrap();
    assert_eq!(loaded.options.win_fame, 8);
    assert!(loaded.options.friendly_bandit);
    assert_eq!(loaded.options.discard_limit, 9);
    assert!(loaded.options.harbormaster);
    let replayed = loaded.new_state().unwrap();
    assert_eq!(replayed.win_fame, 8);
    assert!(replayed.friendly_bandit);
    assert_eq!(replayed.discard_limit, 9);
    assert!(replayed.harbormaster_on);

    // Harbormaster awards +2 fame at 3+ dock points (1 per village, 2 per town) and transfers strictly above.
    let mut hm = GameState::with_options(GameOptions::new(3).seed(42).harbormaster(true)).unwrap();
    let dock_verts: Vec<usize> = (0..hm.board.vertex_count())
        .filter(|&v| hm.board.vertex_dock[v].is_some())
        .collect();
    // Pick two non-adjacent dock vertices for player 0 (1 village + 1 town = 3 dock points).
    let d0 = dock_verts[0];
    hm.v_owner[d0] = Some(0);
    hm.v_level[d0] = 1;
    hm.villages[0].push(d0);
    let d1 = dock_verts
        .iter()
        .copied()
        .find(|&v| hm.vertex_free(v))
        .expect("second non-adjacent dock vertex");
    hm.v_owner[d1] = Some(0);
    hm.v_level[d1] = 1;
    hm.villages[0].push(d1);
    hm.update_harbormaster(0);
    assert_eq!(hm.harbormaster, None); // 2 dock pts not enough
    hm.phase = Phase::Main;
    hm.current = 0;
    hm.hands[0] = [0, 0, 0, 2, 3];
    hm.apply(&Action::Town(d0)).unwrap(); // now 2 + 1 = 3 dock pts
    assert_eq!(hm.dock_points(0), 3);
    assert_eq!(hm.harbormaster, Some(0));
    assert_eq!(hm.public_fame(0), 5); // 1 village + 1 town (2) + Harbormaster (2)

    // Safe Hands (discard_limit = 9) lets an 8-card hand survive a 7 without discarding,
    // while discard_limit = 0 skips discards for any hand size.
    let mut safe = GameState::with_options(GameOptions::new(3).seed(42).discard_limit(9).luck(
        SharedLuck::from_luck(Luck {
            dice: vec![2, 3], // 3 + 4 = 7
            steal: vec![],
            deck: vec![],
        }),
    ))
    .unwrap();
    safe.phase = Phase::PreRoll;
    safe.current = 0;
    safe.hands[0] = [4, 4, 0, 0, 0]; // 8 cards <= 9
    safe.hands[1] = [5, 5, 0, 0, 0]; // 10 cards > 9 -> must discard 5
    safe.apply(&Action::Roll).unwrap();
    assert_eq!(safe.phase, Phase::Discard);
    assert_eq!(safe.discards.get(&0), None);
    assert_eq!(safe.discards.get(&1), Some(&5));

    let mut no_disc = GameState::with_options(GameOptions::new(3).seed(42).discard_limit(0).luck(
        SharedLuck::from_luck(Luck {
            dice: vec![1, 4], // 2 + 5 = 7
            steal: vec![],
            deck: vec![],
        }),
    ))
    .unwrap();
    no_disc.phase = Phase::PreRoll;
    no_disc.current = 0;
    no_disc.hands[0] = [6, 6, 0, 0, 0]; // 12 cards, but discard_limit = 0 -> no discard
    no_disc.apply(&Action::Roll).unwrap();
    assert_eq!(no_disc.phase, Phase::Bandit);
    assert!(no_disc.discards.is_empty());
}
