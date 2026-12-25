//! Comprehensive tests for the Rust terminal renderer (`hexfield::render`),
//! including permanent SHA-256 golden checksums and live byte-for-byte parity
//! verification against Python `hexfield/render.py`.

use std::path::Path;
use std::process::Command;

use sha2::{Digest, Sha256};

use hexfield::constants::{COST_TOWN, COST_TRAIL, HOARD, LANDMARK, PATHFINDER, RANGER, WINDFALL};
use hexfield::game::{Action, EventPlayer, GameEvent, GameOptions, GameState, Layout, Phase};
use hexfield::render::{
    BUILDS, Canvas, DICE, GROUT_BG, GROUT_FG, OCEAN_BG, OCEAN_FG, PLAYER_COLOR_NAMES,
    PLAYER_COLORS, RES_ABBR, RES_CHIP_BG, RES_CHIP_FG, Renderer, Style, TERRAIN_BG, TERRAIN_FG,
    TERRAIN_TXT, TOKEN_BG, clip, event_icon, pad, plural, second_person, strip_ansi, term_width,
    trades_short, use_color_default, visible_len,
};
use hexfield::rng::Seed;

fn sha256_hex(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Build a rich, deterministic mid-game 4-player state using only legal actions
/// (so both Python and Rust produce the exact same state from the same seed & action sequence).
fn deterministic_4p_state() -> GameState {
    let mut s = GameState::with_options(GameOptions::new(4).seed(Seed::from_u64(42)).names(vec![
        "You".to_string(),
        "Vera".to_string(),
        "Otto".to_string(),
        "Nadia".to_string(),
    ]))
    .unwrap();

    // Complete snake-draft setup deterministically using first legal vertex/edge each step.
    for _ in 0..8 {
        let p = s.actor();
        let v = s.legal_villages(p, true)[0];
        s.apply(&Action::Settle(v)).unwrap();
        let e = s.legal_setup_trails(p)[0];
        s.apply(&Action::Trail(e)).unwrap();
    }
    assert_eq!(s.phase, Phase::PreRoll);

    // Roll a non-7 forced total, give human resources, build a trail, town, buy venture, etc.
    s.apply(&Action::RollForced(8)).unwrap();
    s.last_roll = Some((Some(3), Some(5), 8));
    s.hands[0] = [3, 2, 2, 3, 4];
    s.hands[1] = [1, 1, 0, 2, 1];
    let e0 = s.legal_trails(0)[0];
    s.apply(&Action::Trail(e0)).unwrap();
    let v_town = s.villages[0][0];
    s.apply(&Action::Town(v_town)).unwrap();
    s.apply(&Action::BuyVenture).unwrap();

    // Also populate ventures, awards, and diverse events to exercise every panel & log branch.
    s.ventures[0][RANGER] = 2;
    s.ventures[0][PATHFINDER] = 1;
    s.ventures[0][LANDMARK] = 1;
    s.new_ventures[0][HOARD] = 1;
    s.new_ventures[0][WINDFALL] = 1;
    s.ventures[1][LANDMARK] = 2; // opponent's landmark must stay hidden in panel!
    s.rangers[0] = 3;
    s.longest = Some(0);
    s.patrol = Some(1);
    s.trail_len[0] = 5;
    s.bandit = 3;

    // Add representative events including private & private_steal.
    s.log(
        "Vera steals a card from You",
        "steal",
        Some(EventPlayer::Single(1)),
    );
    s.log(
        "(Vera stole stone from You)",
        "private_steal",
        Some(EventPlayer::Pair(1, 0)),
    );
    s.log(
        "(Otto stole clay from Nadia)",
        "private_steal",
        Some(EventPlayer::Pair(2, 3)),
    );
    s.log(
        "(you drew: ranger)",
        "private",
        Some(EventPlayer::Single(1)),
    );
    s.log("--- You's turn ---", "turn", Some(EventPlayer::Single(0)));
    s.log(
        "You WINS with 10 fame!",
        "win",
        Some(EventPlayer::Single(0)),
    );

    s
}

/// Build a deterministic 6-player (30-hex large board) state.
fn deterministic_6p_state() -> GameState {
    let mut s = GameState::with_options(GameOptions::new(6).seed(Seed::from_u64(99)).names(vec![
        "You".to_string(),
        "Vera".to_string(),
        "Otto".to_string(),
        "Nadia".to_string(),
        "Hector".to_string(),
        "Iris".to_string(),
    ]))
    .unwrap();

    for _ in 0..12 {
        let p = s.actor();
        let v = s.legal_villages(p, true)[0];
        s.apply(&Action::Settle(v)).unwrap();
        let e = s.legal_setup_trails(p)[0];
        s.apply(&Action::Trail(e)).unwrap();
    }
    s.last_roll = Some((Some(4), Some(3), 7));
    s.hands[0] = [2, 1, 0, 2, 3];
    let v_town = s.villages[0][0];
    s.apply(&Action::RollForced(6)).unwrap();
    s.last_roll = Some((Some(4), Some(3), 7));
    s.apply(&Action::Town(v_town)).unwrap();
    s
}

#[test]
fn constants_and_style_match_spec() {
    assert_eq!(TERRAIN_BG, [28, 130, 107, 178, 245, 180]);
    assert_eq!(TERRAIN_FG, [157, 223, 230, 230, 255, 94]);
    assert_eq!(
        TERRAIN_TXT,
        ["TIMBER", "CLAY", "WOOL", "GRAIN", "STONE", "BADLANDS"]
    );
    assert_eq!(RES_CHIP_BG, [28, 130, 107, 178, 245]);
    assert_eq!(RES_CHIP_FG, [231, 231, 231, 16, 16]);
    assert_eq!(
        (OCEAN_BG, OCEAN_FG, GROUT_BG, GROUT_FG, TOKEN_BG),
        (24, 31, 237, 243, 230)
    );
    assert_eq!(PLAYER_COLORS, [196, 39, 208, 255, 77, 170]);
    assert_eq!(
        PLAYER_COLOR_NAMES,
        ["Red", "Blue", "Orange", "White", "Green", "Purple"]
    );
    assert_eq!(DICE, ['⚀', '⚁', '⚂', '⚃', '⚄', '⚅']);
    assert_eq!(RES_ABBR, ["Ti", "Cl", "Wo", "Gr", "St"]);
    assert_eq!(BUILDS.len(), 4);

    let expected_icons = [
        ("build", "⌂"),
        ("roll", "⚄"),
        ("produce", "+"),
        ("bandit", "☗"),
        ("steal", "✋"),
        ("venture", "★"),
        ("trade", "⇄"),
        ("award", "♛"),
        ("discard", "−"),
        ("win", "♛"),
        ("other", "·"),
    ];
    for (kind, icon) in expected_icons {
        assert_eq!(event_icon(kind), icon, "icon mismatch for {kind}");
    }

    let c_on = Style::new(true);
    let c_off = Style::new(false);
    assert_eq!(c_on.paint("hi", None, None, false, false, false), "hi");
    assert_eq!(
        c_on.paint("hi", Some(196), Some(230), true, true, true),
        "\x1b[1;2;3;38;5;196;48;5;230mhi\x1b[0m"
    );
    assert_eq!(
        c_off.paint("hi", Some(196), Some(230), true, true, true),
        "hi"
    );
    assert_eq!(c_on.bold("x"), "\x1b[1mx\x1b[0m");
    assert_eq!(c_on.dim("x"), "\x1b[2mx\x1b[0m");
    assert_eq!(c_on.fg("x", 42), "\x1b[38;5;42mx\x1b[0m");
    assert_eq!(c_on.fg_bold("x", 42), "\x1b[1;38;5;42mx\x1b[0m");
    assert_eq!(c_on.fg_italic("x", 42), "\x1b[3;38;5;42mx\x1b[0m");
    assert_eq!(
        c_on.fg_bg_bold("x", 16, 226),
        "\x1b[1;38;5;16;48;5;226mx\x1b[0m"
    );
}

#[test]
fn ansi_and_text_helpers() {
    let styled = "\x1b[1;38;5;226mGREAT TRAIL\x1b[0m";
    assert_eq!(strip_ansi(styled), "GREAT TRAIL");
    assert_eq!(visible_len(styled), 11);
    assert_eq!(pad(styled, 15), format!("{styled}    "));
    assert_eq!(pad(styled, 5), styled);
    // Incomplete or non-SGR escape sequence is preserved (matching ANSI_RE).
    assert_eq!(strip_ansi("\x1b[1;2"), "\x1b[1;2");
    assert_eq!(strip_ansi("a\x1b[2Jb"), "a\x1b[2Jb");

    // clip with ASCII and Unicode
    assert_eq!(clip("hello", 5), "hello");
    assert_eq!(clip("hello!", 5), "hell…");
    assert_eq!(clip("hello", 1), "…");
    assert_eq!(clip("hello", 0), "…");
    assert_eq!(clip("→ café", 4), "→ c…");

    // plural
    assert_eq!(plural(0, "card", None), "0 cards");
    assert_eq!(plural(1, "card", None), "1 card");
    assert_eq!(plural(3, "card", None), "3 cards");
    assert_eq!(plural(2, "town", Some("towns")), "2 towns");
    assert_eq!(plural(1, "town", Some("towns")), "1 town");
    assert_eq!(plural(2, "card", Some("")), "2 cards");

    // trades_short
    assert_eq!(
        trades_short(&[1, 1, 0, 0, 0], &COST_TRAIL, &[4, 4, 4, 4, 4]),
        Some(0)
    );
    assert_eq!(
        trades_short(&[5, 0, 0, 0, 0], &COST_TRAIL, &[4, 4, 4, 4, 4]),
        Some(1)
    );
    assert_eq!(
        trades_short(&[4, 0, 0, 0, 0], &COST_TRAIL, &[4, 4, 4, 4, 4]),
        None
    );
    assert_eq!(
        trades_short(&[3, 0, 0, 0, 0], &COST_TRAIL, &[2, 4, 4, 4, 4]),
        Some(1)
    );
    assert_eq!(
        trades_short(&[0, 0, 0, 0, 7], &COST_TOWN, &[4, 4, 4, 4, 2]),
        Some(2)
    );
    assert_eq!(
        trades_short(&[0, 0, 0, 0, 6], &COST_TOWN, &[4, 4, 4, 4, 2]),
        None
    );

    // term_width and use_color_default return sane values without panicking
    assert!(term_width() > 0);
    let _ = use_color_default();
}

#[test]
fn second_person_grammar_parity() {
    let verbs = [
        ("builds", "build"),
        ("rolls", "roll"),
        ("receives", "receive"),
        ("collects", "collect"),
        ("trades", "trade"),
        ("steals", "steal"),
        ("plays", "play"),
        ("buys", "buy"),
        ("moves", "move"),
        ("discards", "discard"),
        ("takes", "take"),
        ("loses", "lose"),
        ("upgrades", "upgrade"),
        ("offers", "offer"),
        ("accepts", "accept"),
        ("declines", "decline"),
        ("WINS", "WIN"),
    ];
    for (third, second) in verbs {
        assert_eq!(
            second_person(&format!("You {third} something"), "You"),
            format!("You {second} something")
        );
    }

    assert_eq!(
        second_person("You builds a village at 5", "Alice"),
        "You builds a village at 5"
    );
    assert_eq!(
        second_person("--- You's turn ---", "You"),
        "--- Your turn ---"
    );
    assert_eq!(
        second_person("Setup complete. You starts.", "You"),
        "Setup complete. You start."
    );
    assert_eq!(
        second_person("You plays Hoard on stone and takes 5 (2 from Vera)", "You"),
        "You play Hoard on stone and take 5 (2 from Vera)"
    );
    assert_eq!(
        second_person("Vera steals a card from You", "You"),
        "Vera steals a card from you"
    );
    assert_eq!(
        second_person("(Vera stole stone from You)", "You"),
        "(Vera stole stone from you)"
    );
    assert_eq!(
        second_person("(You stole stone from Vera)", "You"),
        "(You stole stone from Vera)"
    );
    assert_eq!(
        second_person("Vera trades 1 clay for 1 timber with You", "You"),
        "Vera trades 1 clay for 1 timber with you"
    );
    assert_eq!(
        second_person("Hello! You rolls 7", "You"),
        "Hello! You roll 7"
    );
    assert_eq!(
        second_person("Ready? You collects wool", "You"),
        "Ready? You collect wool"
    );
}

#[test]
fn canvas_clipping_and_ansi_emission() {
    let mut cv = Canvas::new(6, 2);
    assert_eq!((cv.width(), cv.height()), (6, 2));
    cv.put(-1, 0, 'X', Some(196), None, true);
    cv.put(6, 0, 'X', Some(196), None, true);
    cv.ctext(3, 0, "HI", Some(231), Some(24), true);
    cv.text(0, 1, "abcdefg", None, Some(28), false);

    let plain = cv.lines(false);
    assert_eq!(plain, vec!["  HI  ", "abcdef"]);

    let colored = cv.lines(true);
    assert_eq!(colored.len(), 2);
    assert_eq!(strip_ansi(&colored[0]), "  HI  ");
    assert_eq!(strip_ansi(&colored[1]), "abcdef");
    assert!(colored[0].contains("\x1b[0;1;38;5;231;48;5;24mHI"));
    assert!(colored[0].ends_with("\x1b[0m"));
}

#[test]
fn no_color_mode_contains_zero_ansi_sequences() {
    let s4 = deterministic_4p_state();
    let r4 = Renderer::new(&s4, 0, false);
    let wide = r4.screen_with_width(140, Some(&[0, 5, 12]), Some(&[0, 10]), Some(&[0, 3]));
    let narrow = r4.screen_with_width(90, Some(&[0, 5]), Some(&[1, 2]), Some(&[2]));

    assert!(
        !wide.contains('\x1b'),
        "wide no-color screen leaked ANSI escape"
    );
    assert!(
        !narrow.contains('\x1b'),
        "narrow no-color screen leaked ANSI escape"
    );
    assert!(!r4.build_status(0).contains('\x1b'));
    assert!(!r4.hand_chips(&s4.hands[0]).contains('\x1b'));
    assert!(!r4.dice().contains('\x1b'));

    // In no_color mode, buildings use [1]/<1> and trails use player digits, no '~' waves.
    let board = r4.board_lines(None, None, None).join("\n");
    assert!(
        !board.contains('~'),
        "no-color ocean should not have wave chars"
    );
    assert!(
        board.contains("<1>"),
        "human town should render as <1> in no-color"
    );
    assert!(
        board.contains("[1]"),
        "human village should render as [1] in no-color"
    );
    assert!(board.contains(" BANDIT "), "bandit marker should appear");
    // [3, 2, 2, 3, 4] minus trail [1,1,0,0,0], town [0,0,0,2,3], venture [0,0,1,1,1] = [2,1,1,0,0]
    assert!(wide.contains("Ti:2 Cl:1 Wo:1 Gr:0 St:0"));
    assert!(wide.contains("P1 You"));
    assert!(wide.contains("GREAT TRAIL"));
    assert!(wide.contains("GREAT PATROL"));

    // 6-player large board in no-color mode
    let s6 = deterministic_6p_state();
    let r6 = Renderer::new(&s6, 0, false);
    let screen6 = r6.screen_with_width(150, Some(&[0, 79]), Some(&[0, 108]), Some(&[29]));
    assert!(!screen6.contains('\x1b'));
    assert!(screen6.contains("AA")); // 30-hex board has 2-letter hex labels
    assert!(screen6.contains("108")); // 3-digit edge ID overlay
    assert!(screen6.contains("▼▼▼")); // hex highlight marker
}

#[test]
fn wide_vs_narrow_layout_threshold() {
    let s4 = deterministic_4p_state();
    let r4 = Renderer::new(&s4, 0, true);
    let bw = s4.board.width;
    let board = r4.board_lines(None, None, None);
    let panel = r4.panel_lines(52, 6.max(board.len().saturating_sub(26)));

    // Exact side-by-side threshold: bw + 52 + 2
    let threshold = bw + 52 + 2;
    let side_by_side = r4.screen_with_width(threshold, None, None, None);
    let stacked = r4.screen_with_width(threshold - 1, None, None, None);

    assert_eq!(side_by_side.lines().count(), board.len().max(panel.len()));
    assert_eq!(stacked.lines().count(), board.len() + 1 + panel.len());

    // First line of side-by-side has both board and panel top border on the same line
    let first_side = side_by_side.lines().next().unwrap();
    assert!(first_side.contains("╭──"));
    // First line of stacked is pure board (no panel box border)
    let first_stacked = stacked.lines().next().unwrap();
    assert!(!first_stacked.contains("╭──"));

    // Also test 5-6p board threshold
    let s6 = deterministic_6p_state();
    let r6 = Renderer::new(&s6, 0, false);
    let bw6 = s6.board.width;
    let t6 = bw6 + 52 + 2;
    let b6 = r6.board_lines(None, None, None);
    let p6 = r6.panel_lines(52, 6.max(b6.len().saturating_sub(26)));
    assert_eq!(
        r6.screen_with_width(t6, None, None, None).lines().count(),
        b6.len().max(p6.len())
    );
    assert_eq!(
        r6.screen_with_width(t6 - 1, None, None, None)
            .lines()
            .count(),
        b6.len() + 1 + p6.len()
    );
}

#[test]
fn panel_edge_cases_and_build_status() {
    let s = deterministic_4p_state();
    let r = Renderer::new(&s, 0, false);

    // Event visibility
    let priv_mine = GameEvent {
        turn: 1,
        player: Some(EventPlayer::Single(0)),
        kind: "private".to_string(),
        msg: "(you drew: landmark)".to_string(),
    };
    let priv_other = GameEvent {
        turn: 1,
        player: Some(EventPlayer::Single(1)),
        kind: "private".to_string(),
        msg: "(you drew: ranger)".to_string(),
    };
    let steal_involving_me = GameEvent {
        turn: 1,
        player: Some(EventPlayer::Pair(1, 0)),
        kind: "private_steal".to_string(),
        msg: "(Vera stole stone from You)".to_string(),
    };
    let steal_other = GameEvent {
        turn: 1,
        player: Some(EventPlayer::Pair(2, 3)),
        kind: "private_steal".to_string(),
        msg: "(Otto stole clay from Nadia)".to_string(),
    };
    assert!(r.visible_event(&priv_mine));
    assert!(!r.visible_event(&priv_other));
    assert!(r.visible_event(&steal_involving_me));
    assert!(!r.visible_event(&steal_other));

    let panel = r.panel_lines(52, 20).join("\n");
    assert!(panel.contains("(Vera stole stone from you)"));
    assert!(!panel.contains("(Otto stole clay from Nadia)"));
    assert!(!panel.contains("(you drew: ranger)"));
    assert!(panel.contains("(+1 hidden fame)"));
    // Opponent 1 has 2 landmarks (hidden) + 2 villages + GREAT PATROL (2) = 4 public fame (NOT 6)
    let vera_line = panel.lines().find(|l| l.contains("P2 Vera")).unwrap();
    assert!(
        vera_line.contains("P2 Vera       4"),
        "expected Vera public fame 4, got: {vera_line}"
    );

    // Dice rendering variants
    let mut s_dice = deterministic_4p_state();
    s_dice.last_roll = None;
    assert_eq!(Renderer::new(&s_dice, 0, false).dice(), "no roll yet");
    assert_eq!(
        Renderer::new(&s_dice, 0, true).dice(),
        "\x1b[2mno roll yet\x1b[0m"
    );
    s_dice.last_roll = Some((None, None, 9));
    assert_eq!(Renderer::new(&s_dice, 0, true).dice(), "9");
    s_dice.last_roll = Some((Some(4), Some(3), 7));
    assert!(
        Renderer::new(&s_dice, 0, true)
            .dice()
            .contains("\x1b[1;38;5;160m 7\x1b[0m")
    );

    // Phase::Over uses s.current for the panel title
    s_dice.phase = Phase::Over;
    s_dice.current = 2;
    let over_panel = Renderer::new(&s_dice, 0, false)
        .panel_lines(46, 5)
        .join("\n");
    assert!(over_panel.contains("Otto · game over"));

    // UTF-8 player name truncation in pname
    s_dice.names[0] = "Éclair-LongName".to_string();
    assert_eq!(
        Renderer::new(&s_dice, 0, false).pname(0, Some(8)),
        "Éclair-L"
    );

    // buildable, build_status (including tie-breaking order), hand_change
    let mut s2 = deterministic_4p_state();
    // With 5 timber at 4:1 -> spare = (5-1)/4 = 1, miss = 1 for trail -> 1 trade away!
    s2.hands[0] = [5, 0, 0, 0, 0];
    let r2 = Renderer::new(&s2, 0, false);
    assert!(r2.buildable(0, None).is_empty());
    assert_eq!(
        r2.build_status(0),
        "  Can build: nothing · trail 1 trade away [t]"
    );

    // Tie-break: 0 timber, 4 clay, 1 wool, 1 grain, 0 stone ->
    // trail needs 1 timber (spare clay=3 -> 0 trades at 4:1), wait: with 5 clay, 1 wool, 1 grain, 0 stone:
    // trail needs 1 timber, spare clay=(5-1)/4=1 -> 1 trade away
    // venture needs 1 stone, spare clay=5/4=1 -> 1 trade away
    // Both are 1 trade away; BUILDS order puts trail before venture!
    s2.hands[0] = [0, 5, 1, 1, 0];
    assert_eq!(
        Renderer::new(&s2, 0, false).build_status(0),
        "  Can build: nothing · trail 1 trade away [t]"
    );

    // hand_change: gaining clay unlocks trail; losing grain/stone gives up town
    let r2_after = Renderer::new(&s2, 0, false);
    let before = [1, 0, 0, 2, 3];
    let after = [1, 1, 0, 1, 2];
    assert_eq!(
        r2_after.hand_change(&before, &after, 0),
        "unlocks trail · gives up town"
    );
    assert_eq!(
        r2_after.hand_change(&[0; 5], &[0; 5], 0),
        "doesn't change what you can build"
    );

    // Beginner board renders cleanly with all terrain names and fixed docks
    let sb = GameState::with_options(
        GameOptions::new(4)
            .seed(Seed::from_u64(7))
            .layout(Layout::Beginner),
    )
    .unwrap();
    let rb = Renderer::new(&sb, 0, true);
    let b_text = strip_ansi(&rb.board_lines(None, None, None).join("\n"));
    for terrain in TERRAIN_TXT {
        assert!(b_text.contains(terrain), "missing terrain {terrain}");
    }
    assert!(b_text.contains(" 3:1 "));
    assert!(b_text.contains(" GR 2:1 "));
    assert!(b_text.contains(" ST 2:1 "));
    assert!(b_text.contains(" TI 2:1 "));
    assert!(b_text.contains(" CL 2:1 "));
    assert!(b_text.contains(" WO 2:1 "));
}

/// Permanent SHA-256 golden parity tests recorded directly from Python `hexfield/render.py`.
/// These run even after the Python source tree is removed.
#[test]
fn golden_sha256_parity_with_python_reference() {
    let s4 = deterministic_4p_state();
    let s6 = deterministic_6p_state();
    let sb = GameState::with_options(
        GameOptions::new(4)
            .seed(Seed::from_u64(7))
            .layout(Layout::Beginner)
            .names(vec![
                "You".to_string(),
                "Vera".to_string(),
                "Otto".to_string(),
                "Nadia".to_string(),
            ]),
    )
    .unwrap();

    type GoldenCase<'a> = (
        &'a str,
        &'a GameState,
        bool,
        usize,
        Option<&'a [usize]>,
        Option<&'a [usize]>,
        Option<&'a [usize]>,
        &'a str,
    );

    let cases: [GoldenCase<'_>; 8] = [
        (
            "4p_color_wide",
            &s4,
            true,
            140,
            None,
            None,
            None,
            "bea3edb559c380074e158100512cc76c429dc2cc89d9caaeb172b1fb150bed2d",
        ),
        (
            "4p_nocolor_wide",
            &s4,
            false,
            140,
            None,
            None,
            None,
            "7bd79a52b14769f0e54a6d3909e7a55b86e79050d10ee8e03f03701a8c49149e",
        ),
        (
            "4p_color_narrow",
            &s4,
            true,
            100,
            Some(&[0, 5, 12]),
            Some(&[0, 10, 71]),
            Some(&[0, 3]),
            "6ff283ca460bbafc3ae198e4cc7c2356f8ec7ca73cc7aaf83a92d9c0182e47bd",
        ),
        (
            "4p_nocolor_narrow",
            &s4,
            false,
            100,
            Some(&[0, 5, 12]),
            Some(&[0, 10, 71]),
            Some(&[0, 3]),
            "4ee793dda172b368bca56845d30a8a7dd80e45685fe52a00a8f397cd9a927586",
        ),
        (
            "6p_color_wide",
            &s6,
            true,
            150,
            None,
            None,
            None,
            "fb049fd76194af30e44ea159279cf1e442c26b9e2add8853d5662d67a79158cb",
        ),
        (
            "6p_nocolor_wide",
            &s6,
            false,
            150,
            Some(&[0, 79]),
            Some(&[0, 100, 108]),
            Some(&[0, 29]),
            "e63fb32bb32135c0eac28ede750ef143c1876fbaf004f1eaa06b5b7a2b84be03",
        ),
        (
            "6p_color_narrow",
            &s6,
            true,
            120,
            None,
            None,
            None,
            "e5198026d7627c5be1c6f2a44163015f9a67c85ad5d864fe084fc9b794f60276",
        ),
        (
            "beginner_color_wide",
            &sb,
            true,
            140,
            None,
            None,
            None,
            "075ba0f5739eeb134e0a67dd1299179fa95e01c70da36c31c8f16c42b784b1de",
        ),
    ];

    for (name, state, color, term_w, vids, eids, hl, expected_sha) in cases {
        let out = Renderer::new(state, 0, color).screen_with_width(term_w, vids, eids, hl);
        assert_eq!(
            sha256_hex(&out),
            expected_sha,
            "golden SHA-256 mismatch for case `{name}`"
        );
    }
}

/// Live byte-for-byte parity test against Python `hexfield/render.py` whenever the Python
/// source tree is still present in the repository.
#[test]
fn byte_for_byte_parity_with_python_render() {
    if !Path::new("hexfield/render.py").exists() {
        return;
    }

    let py_script = r#"
import json
from hexfield.game import GameState
from hexfield.render import Renderer
from hexfield.constants import RANGER, PATHFINDER, HOARD, WINDFALL, LANDMARK
import hexfield.render as R

def make_4p():
    s = GameState(4, seed=42, names=["You", "Vera", "Otto", "Nadia"])
    for _ in range(8):
        p = s.actor()
        v = s.legal_villages(p, setup=True)[0]
        s.apply(("settle", v))
        e = s.legal_setup_trails(p)[0]
        s.apply(("trail", e))
    s.apply(("roll", 8))
    s.last_roll = (3, 5, 8)
    s.hands[0] = [3, 2, 2, 3, 4]
    s.hands[1] = [1, 1, 0, 2, 1]
    e0 = s.legal_trails(0)[0]
    s.apply(("trail", e0))
    v_town = s.villages[0][0]
    s.apply(("town", v_town))
    s.apply(("buy_venture",))
    s.ventures[0][RANGER] = 2
    s.ventures[0][PATHFINDER] = 1
    s.ventures[0][LANDMARK] = 1
    s.new_ventures[0][HOARD] = 1
    s.new_ventures[0][WINDFALL] = 1
    s.ventures[1][LANDMARK] = 2
    s.rangers[0] = 3
    s.longest = 0
    s.patrol = 1
    s.trail_len[0] = 5
    s.bandit = 3
    s.log("Vera steals a card from You", "steal", 1)
    s.log("(Vera stole stone from You)", "private_steal", (1, 0))
    s.log("(Otto stole clay from Nadia)", "private_steal", (2, 3))
    s.log("(you drew: ranger)", "private", 1)
    s.log("--- You's turn ---", "turn", 0)
    s.log("You WINS with 10 fame!", "win", 0)
    return s

def make_6p():
    s = GameState(6, seed=99, names=["You", "Vera", "Otto", "Nadia", "Hector", "Iris"])
    for _ in range(12):
        p = s.actor()
        v = s.legal_villages(p, setup=True)[0]
        s.apply(("settle", v))
        e = s.legal_setup_trails(p)[0]
        s.apply(("trail", e))
    s.last_roll = (4, 3, 7)
    s.hands[0] = [2, 1, 0, 2, 3]
    v_town = s.villages[0][0]
    s.apply(("roll", 6))
    s.last_roll = (4, 3, 7)
    s.apply(("town", v_town))
    return s

def render_case(s, color, term_w, vids, eids, hl):
    R.term_width = lambda: term_w
    r = Renderer(s, 0, color)
    return {
        "screen": r.screen(vertex_ids=vids, edge_ids=eids, highlight=hl),
        "build_status": r.build_status(0),
        "hand_chips": r.hand_chips(s.hands[0]),
        "dice": r.dice(),
        "pname_w": r.pname(0, 8),
        "pname_none": r.pname(1),
    }

s4 = make_4p()
s6 = make_6p()
sb = GameState(4, seed=7, layout="beginner", names=["You", "Vera", "Otto", "Nadia"])

out = {
    "4p_color_wide": render_case(s4, True, 140, None, None, None),
    "4p_nocolor_wide": render_case(s4, False, 140, None, None, None),
    "4p_color_narrow": render_case(s4, True, 100, [0, 5, 12], [0, 10, 71], [0, 3]),
    "4p_nocolor_narrow": render_case(s4, False, 100, [0, 5, 12], [0, 10, 71], [0, 3]),
    "6p_color_wide": render_case(s6, True, 150, None, None, None),
    "6p_nocolor_wide": render_case(s6, False, 150, [0, 79], [0, 100, 108], [0, 29]),
    "6p_color_narrow": render_case(s6, True, 120, None, None, None),
    "beginner_color_wide": render_case(sb, True, 140, None, None, None),
}
print(json.dumps(out))
"#;

    let output = Command::new("python3")
        .arg("-c")
        .arg(py_script)
        .output()
        .expect("failed to run python3 for render parity check");
    assert!(
        output.status.success(),
        "python3 parity script failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let py: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("invalid JSON from python3");

    let s4 = deterministic_4p_state();
    let s6 = deterministic_6p_state();
    let sb = GameState::with_options(
        GameOptions::new(4)
            .seed(Seed::from_u64(7))
            .layout(Layout::Beginner)
            .names(vec![
                "You".to_string(),
                "Vera".to_string(),
                "Otto".to_string(),
                "Nadia".to_string(),
            ]),
    )
    .unwrap();

    type ParityCase<'a> = (
        &'a str,
        &'a GameState,
        bool,
        usize,
        Option<&'a [usize]>,
        Option<&'a [usize]>,
        Option<&'a [usize]>,
    );

    let cases: [ParityCase<'_>; 8] = [
        ("4p_color_wide", &s4, true, 140, None, None, None),
        ("4p_nocolor_wide", &s4, false, 140, None, None, None),
        (
            "4p_color_narrow",
            &s4,
            true,
            100,
            Some(&[0, 5, 12]),
            Some(&[0, 10, 71]),
            Some(&[0, 3]),
        ),
        (
            "4p_nocolor_narrow",
            &s4,
            false,
            100,
            Some(&[0, 5, 12]),
            Some(&[0, 10, 71]),
            Some(&[0, 3]),
        ),
        ("6p_color_wide", &s6, true, 150, None, None, None),
        (
            "6p_nocolor_wide",
            &s6,
            false,
            150,
            Some(&[0, 79]),
            Some(&[0, 100, 108]),
            Some(&[0, 29]),
        ),
        ("6p_color_narrow", &s6, true, 120, None, None, None),
        ("beginner_color_wide", &sb, true, 140, None, None, None),
    ];

    for (name, state, color, term_w, vids, eids, hl) in cases {
        let r = Renderer::new(state, 0, color);
        let expected = &py[name];

        let got_screen = r.screen_with_width(term_w, vids, eids, hl);
        let exp_screen = expected["screen"].as_str().unwrap();
        if got_screen != exp_screen {
            let got_lines: Vec<&str> = got_screen.lines().collect();
            let exp_lines: Vec<&str> = exp_screen.lines().collect();
            for (idx, (g, e)) in got_lines.iter().zip(exp_lines.iter()).enumerate() {
                if g != e {
                    panic!(
                        "mismatch in case `{name}` at line {idx}:\n  rust:   {g:?}\n  python: {e:?}"
                    );
                }
            }
            panic!(
                "line count mismatch in case `{name}`: rust={}, python={}",
                got_lines.len(),
                exp_lines.len()
            );
        }

        assert_eq!(
            r.build_status(0),
            expected["build_status"].as_str().unwrap(),
            "build_status mismatch in {name}"
        );
        assert_eq!(
            r.hand_chips(&state.hands[0]),
            expected["hand_chips"].as_str().unwrap(),
            "hand_chips mismatch in {name}"
        );
        assert_eq!(
            r.dice(),
            expected["dice"].as_str().unwrap(),
            "dice mismatch in {name}"
        );
        assert_eq!(
            r.pname(0, Some(8)),
            expected["pname_w"].as_str().unwrap(),
            "pname(0, 8) mismatch in {name}"
        );
        assert_eq!(
            r.pname(1, None),
            expected["pname_none"].as_str().unwrap(),
            "pname(1, None) mismatch in {name}"
        );
    }
}
