//! Terminal game UI, command parser, interactive play, replays, saved games list, and coach stats.
//!
//! Direct port of `hexfield/cli.py` with injectable I/O streams and store directory for
//! deterministic, TTY-free testing.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use serde_json::{Map, Value, json};

use crate::ai::{
    AIPlayer, Decision, PlanStep, VERDICTS, describe, describe_action, style_note, verdict,
};
use crate::constants::{BADLANDS, RANGER, RES_NAMES, parse_res, pips};
use crate::game::{Action, DiceMode, GameState, IllegalAction, Layout, Phase, fmt_cards};
use crate::match_runner::{
    HumanReply, public_reason, resolve_proposal_with, rotate_bot_names, seat_plan,
};
use crate::record::{Entry, Record, RecordOptions};
use crate::render::{
    PLAYER_COLOR_NAMES, PLAYER_COLORS, RES_ABBR, Renderer, Style, clip, pad, plural, second_person,
    term_width, use_color_default,
};
use crate::rng::{PyRandom, Seed, new_seed};
use crate::store;

const HELP_ROWS: &[(&str, &[(&str, &str)])] = &[
    (
        "COMMANDS",
        &[
            ("r, roll", "roll the dice"),
            (
                "v [n], village [n]",
                "village at vertex n (no n: list the spots)",
            ),
            ("tn [n], town [n]", "upgrade your village at n to a town"),
            (
                "tr [e], trail [e]",
                "trail on edge e (no e: show the edge ids)",
            ),
            ("vn, venture", "buy a venture"),
            ("rg, ranger", "play a ranger"),
            ("pf, pathfinder", "play a pathfinder"),
            ("hoard <res>", "play hoard, e.g. hoard stone"),
            (
                "windfall <res> <res>",
                "play windfall, e.g. windfall grain stone",
            ),
            ("t <give> <get> [n]", "bank/dock trade at your best ratio;"),
            ("", "n = number of trades, e.g. t timber stone 2"),
            (
                "offer <cards> for <cards>",
                "offer the bots a trade: offer 2 timber for stone",
            ),
            ("", "(a bot that says no may name its price)"),
            ("e, end", "end your turn"),
        ],
    ),
    (
        "COACHING",
        &[
            ("h, hint", "engine's top options for this decision"),
            ("eval", "engine evaluation of every player + production"),
            (
                "review [on|off]",
                "post-move review of your decisions (default on)",
            ),
            ("reason [on|off]", "show the bots' reasoning (default on)"),
            ("undo", "take back your last decision (dice stay the same)"),
        ],
    ),
    (
        "VIEW",
        &[
            ("b, board", "redraw the board"),
            ("ids", "show all vertex ids"),
            ("log [n]", "recent events"),
            ("cost", "building costs"),
            ("stats", "dice histogram"),
            ("q, quit", "quit (asks first)"),
        ],
    ),
];

/// Render the boxed command reference shown by `help` / `?`.
pub fn help_text() -> String {
    let left = HELP_ROWS
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(k, _)| k.chars().count()))
        .max()
        .unwrap_or(0)
        + 2;
    let right_max = HELP_ROWS
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(_, v)| v.chars().count()))
        .max()
        .unwrap_or(0);
    let inner = left + right_max + 2;
    let mut out = vec![String::new()];
    for (i, &(title, rows)) in HELP_ROWS.iter().enumerate() {
        let (c_left, c_right) = if i == 0 {
            ('┌', '┐')
        } else {
            ('├', '┤')
        };
        let bar_len = inner.saturating_sub(title.chars().count() + 3);
        out.push(format!(
            " {c_left}─ {title} {}{c_right}",
            "─".repeat(bar_len)
        ));
        let v_width = inner.saturating_sub(left + 1);
        for &(k, v) in rows {
            out.push(format!(" │ {k:<left$}{v:<v_width$}│"));
        }
    }
    out.push(format!(" └{}┘", "─".repeat(inner)));
    out.push(" Resources: timber (t) clay (c) wool (w) grain (g) stone (s).".to_string());
    out.push(
        " Cards: \"2 timber stone\", \"t t s\", \"2t 1s\".  Vertices and edges are numbered, hexes lettered."
            .to_string(),
    );
    out.push(" Bandit: a hex letter, optionally with a victim: F  or  F vera.".to_string());
    out.join("\n") + "\n"
}

fn parse_seed(s: &str) -> Result<Seed, String> {
    Seed::from_decimal_str(s)
}

fn parse_opponents(s: &str) -> Result<usize, String> {
    let n: usize = s
        .parse()
        .map_err(|_| format!("invalid number of opponents: '{s}'"))?;
    if (2..=5).contains(&n) {
        Ok(n)
    } else {
        Err(format!("invalid value '{s}': must be 2, 3, 4, or 5"))
    }
}

fn parse_seat(s: &str) -> Result<usize, String> {
    let n: usize = s.parse().map_err(|_| format!("invalid seat: '{s}'"))?;
    if (1..=6).contains(&n) {
        Ok(n)
    } else {
        Err(format!("invalid value '{s}': must be between 1 and 6"))
    }
}

/// Command-line options for the `hexfield` terminal client.
#[derive(Debug, Clone, Parser)]
#[command(
    name = "hexfield",
    version = crate::VERSION,
    about = "Hex-board settling and trading game vs. tough bots"
)]
pub struct CliArgs {
    /// number of bots (4 or 5 play the large board with a special building phase)
    #[arg(
        short = 'o',
        long,
        default_value_t = 3,
        value_parser = parse_opponents
    )]
    pub opponents: usize,

    /// bot difficulty
    #[arg(
        short = 'l',
        long,
        default_value = "hard",
        value_parser = ["easy", "medium", "hard"]
    )]
    pub level: String,

    /// how the bots like to play (mixed: each bot gets its own style)
    #[arg(
        long,
        default_value = "mixed",
        value_parser = ["mixed", "balanced", "builder", "citizen", "general", "trader"]
    )]
    pub styles: String,

    /// balanced: the 36 dice combinations are dealt from a shuffled deck
    #[arg(long, default_value = "random", value_parser = ["random", "balanced"])]
    pub dice: String,

    /// beginner: the fixed starting map (up to 4 players)
    #[arg(long, default_value = "random", value_parser = ["random", "beginner"])]
    pub layout: String,

    /// deals the same board and table again (the dice are always new)
    #[arg(long, allow_hyphen_values = true, value_parser = parse_seed)]
    pub seed: Option<Seed>,

    /// your seat (1 = goes first)
    #[arg(long, value_parser = parse_seat)]
    pub seat: Option<usize>,

    /// pick up a saved game (default: the latest)
    #[arg(long, num_args = 0..=1, default_missing_value = "last", value_name = "ID")]
    pub resume: Option<String>,

    /// list your saved games
    #[arg(long)]
    pub games: bool,

    /// step through a saved game ('last' = the latest)
    #[arg(long, value_name = "ID")]
    pub replay: Option<String>,

    /// your coach statistics across finished games
    #[arg(long)]
    pub stats: bool,

    /// don't write this game to disk
    #[arg(long = "no-save")]
    pub no_save: bool,

    /// your display name
    #[arg(long, default_value = "You")]
    pub name: String,

    /// disable ANSI colors
    #[arg(long = "no-color")]
    pub no_color: bool,

    /// disable post-move review
    #[arg(long = "no-review")]
    pub no_review: bool,

    /// hide bot reasoning
    #[arg(long = "no-reasoning")]
    pub no_reasoning: bool,

    /// no pause between bot actions
    #[arg(long)]
    pub fast: bool,

    /// seconds between bot actions
    #[arg(long, default_value_t = 0.15)]
    pub delay: f64,

    /// always ask before rolling (default: auto-roll unless you can play a ranger)
    #[arg(long = "no-autoroll")]
    pub no_autoroll: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            opponents: 3,
            level: "hard".to_string(),
            styles: "mixed".to_string(),
            dice: "random".to_string(),
            layout: "random".to_string(),
            seed: None,
            seat: None,
            resume: None,
            games: false,
            replay: None,
            stats: false,
            no_save: false,
            name: "You".to_string(),
            no_color: false,
            no_review: false,
            no_reasoning: false,
            fast: false,
            delay: 0.15,
            no_autoroll: false,
        }
    }
}

impl CliArgs {
    pub fn autoroll(&self) -> bool {
        !self.no_autoroll
    }

    pub fn dice_mode(&self) -> DiceMode {
        self.dice.parse().unwrap_or(DiceMode::Random)
    }

    pub fn layout_mode(&self) -> Layout {
        self.layout.parse().unwrap_or(Layout::Random)
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(seat) = self.seat
            && seat > self.opponents + 1
        {
            return Err("seat must be <= number of players".to_string());
        }
        if !self.delay.is_finite()
            || self.delay < 0.0
            || Duration::try_from_secs_f64(self.delay).is_err()
        {
            return Err("delay must be a non-negative finite number of seconds".to_string());
        }
        Ok(())
    }
}

/// Control-flow signal raised by interactive prompts (matching Python's `Quit` and `Undo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Quit,
    Undo,
}

impl fmt::Display for Control {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Control::Quit => f.write_str("quit"),
            Control::Undo => f.write_str("undo"),
        }
    }
}

impl std::error::Error for Control {}

/// Parse card specifications such as `'2 timber stone'`, `'t t s'`, `'2t 1s'` into 5 counts.
pub fn parse_cards<'a>(tokens: impl IntoIterator<Item = &'a str>) -> Option<[i32; 5]> {
    let mut counts = [0i32; 5];
    let mut pending: Option<i32> = None;
    for raw in tokens {
        let tok = raw.to_ascii_lowercase();
        let tok = tok.trim_matches(',');
        if tok.is_empty() || tok == "and" || tok == "+" {
            continue;
        }
        if tok.bytes().all(|b| b.is_ascii_digit()) {
            pending = Some(tok.parse::<i32>().ok()?);
            continue;
        }
        let bytes = tok.as_bytes();
        let lead_end = bytes
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(bytes.len());
        let trail_start = bytes[lead_end..]
            .iter()
            .rposition(|b| !b.is_ascii_digit())
            .map_or(lead_end, |idx| lead_end + idx + 1);
        let before = &tok[..lead_end];
        let name = &tok[lead_end..trail_start];
        let after = &tok[trail_start..];
        let r = parse_res(name)?;
        let n = if !before.is_empty() {
            before.parse::<i32>().ok()?
        } else if !after.is_empty() {
            after.parse::<i32>().ok()?
        } else if let Some(p) = pending
            && p != 0
        {
            p
        } else {
            1
        };
        counts[r] = counts[r].checked_add(n)?;
        pending = None;
    }
    Some(counts)
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round_ties_even() / 1000.0
}

/// Word-wrap `text` into lines of at most `width` Unicode scalar values.
fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if cur.is_empty() {
            cur.push_str(word);
            cur_len = wlen;
        } else if cur_len + 1 + wlen <= width {
            cur.push(' ');
            cur.push_str(word);
            cur_len += 1 + wlen;
        } else {
            lines.push(cur);
            cur = word.to_string();
            cur_len = wlen;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// One recorded coach review row displayed in the end-of-game summary.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewRow {
    pub turn: usize,
    pub phase: String,
    pub label: String,
    pub best: String,
    pub delta: f64,
    pub verdict: String,
}

/// Bot trade offer saved in an undo snapshot so undoing back to it re-asks the human.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeOffer {
    pub proposer: usize,
    pub give: [i32; 5],
    pub get: [i32; 5],
    pub why: String,
}

type AgentSnapshot = (PyRandom, Option<(usize, usize)>);

#[derive(Debug, Clone)]
struct UndoSnapshot {
    state: GameState,
    agents: Vec<Option<AgentSnapshot>>,
    nrev: usize,
    resume: Option<ResumeOffer>,
    rec_len: usize,
}

enum CommandOut<T> {
    Parsed(T),
    Words(Vec<String>),
}

enum MainCmd {
    Action(Action),
    Repeat(usize, Action),
    Offer { give: [i32; 5], get: [i32; 5] },
}

enum MainErr {
    Illegal(IllegalAction),
    Ctrl(Control),
}

impl From<IllegalAction> for MainErr {
    fn from(e: IllegalAction) -> Self {
        MainErr::Illegal(e)
    }
}

impl From<Control> for MainErr {
    fn from(c: Control) -> Self {
        MainErr::Ctrl(c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpotKind {
    Vertex,
    Edge,
}

impl SpotKind {
    const fn name(self) -> &'static str {
        match self {
            SpotKind::Vertex => "vertex",
            SpotKind::Edge => "edge",
        }
    }
}

/// Interactive terminal game session (human vs. 2-5 bots with coach, undo, and persistence).
pub struct Game {
    pub args: CliArgs,
    pub rec: Record,
    pub gid: String,
    pub save_on: bool,
    pub home_dir: PathBuf,
    pub seed: Seed,
    pub human: usize,
    pub s: GameState,
    pub agents: Vec<Option<AIPlayer>>,
    pub coach: AIPlayer,
    pub color: bool,
    pub printed: usize,
    pub review_on: bool,
    pub reason_on: bool,
    pub autoroll: bool,
    pub delay: f64,
    pub reviews: Vec<ReviewRow>,
    pub pending_review: Option<String>,
    pub shown: Option<(usize, usize)>,
    pub last_reason: String,
    /// Set to `false` in unit tests to suppress full board redraws (analogous to monkeypatching `game.show`).
    pub show_board: bool,
    /// Optional forced bot decision consumed on the next `ai_step` (for deterministic tests).
    pub forced_bot_decision: Option<(Decision, String)>,
    history: Vec<UndoSnapshot>,
    resume: Option<ResumeOffer>,
}

impl Game {
    /// Start a new game from CLI args, or resume a saved `record`.
    pub fn new(args: CliArgs, record: Option<Record>, gid: Option<String>) -> Result<Self, String> {
        Self::new_with_home(args, record, gid, store::home())
    }

    /// Start or resume a game storing saves under `home_dir`.
    pub fn new_with_home(
        args: CliArgs,
        record: Option<Record>,
        gid: Option<String>,
        home_dir: PathBuf,
    ) -> Result<Self, String> {
        args.validate()?;
        let rec = match record {
            Some(r) => r,
            None => {
                let seed = args.seed.clone().unwrap_or_else(new_seed);
                let layout = if args.opponents + 1 < 5 {
                    args.layout_mode()
                } else {
                    Layout::Random
                };
                let mut seats = seat_plan(
                    args.opponents,
                    &args.level,
                    &seed,
                    args.seat,
                    Some(&args.name),
                    None,
                    &args.styles,
                )
                .map_err(|e| e.to_string())?;
                rotate_bot_names(&mut seats);
                let mut meta = Map::new();
                meta.insert("mode".to_string(), Value::from("solo"));
                meta.insert("ui".to_string(), Value::from("terminal"));
                Record::new(
                    seed,
                    seats,
                    RecordOptions {
                        dice: args.dice_mode(),
                        layout,
                    },
                    meta,
                    true,
                )
            }
        };
        let gid = gid.unwrap_or_else(store::new_id);
        let save_on = !args.no_save;
        let seed = rec.seed.clone();
        let humans = rec.humans();
        let human = *humans
            .first()
            .ok_or_else(|| "record has no human seat".to_string())?;
        let s = rec.replay(None).map_err(|e| e.to_string())?;

        let mut agents = Vec::with_capacity(rec.seats.len());
        for (p, seat) in rec.seats.iter().enumerate() {
            if seat.is_human() {
                agents.push(None);
            } else {
                let level = seat.level.as_deref().unwrap_or("hard");
                let style = seat.style.as_deref().unwrap_or("balanced");
                let bot_seed = seed.mul_add(7, p as i64);
                let ai = AIPlayer::new(Arc::clone(&s.board), level, Some(&bot_seed), style, None)?;
                agents.push(Some(ai));
            }
        }
        let coach = AIPlayer::hard(Arc::clone(&s.board), Some(&seed));
        let color = use_color_default() && !args.no_color;
        let review_on = !args.no_review;
        let reason_on = !args.no_reasoning;
        let autoroll = args.autoroll();
        let delay = if args.fast { 0.0 } else { args.delay };
        let reviews: Vec<ReviewRow> = rec
            .reviews
            .iter()
            .filter(|r| !r.get("forced").and_then(Value::as_bool).unwrap_or(false))
            .map(|r| ReviewRow {
                turn: r.get("turn").and_then(Value::as_u64).unwrap_or(0) as usize,
                phase: r
                    .get("phase")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                label: r
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                best: r
                    .get("best")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                delta: r.get("delta").and_then(Value::as_f64).unwrap_or(0.0),
                verdict: r
                    .get("verdict")
                    .and_then(Value::as_str)
                    .unwrap_or("best")
                    .to_string(),
            })
            .collect();
        let printed = if rec.entries.is_empty() {
            0
        } else {
            s.events.as_ref().map_or(0, Vec::len)
        };

        Ok(Self {
            args,
            rec,
            gid,
            save_on,
            home_dir,
            seed,
            human,
            s,
            agents,
            coach,
            color,
            printed,
            review_on,
            reason_on,
            autoroll,
            delay,
            reviews,
            pending_review: None,
            shown: None,
            last_reason: String::new(),
            show_board: true,
            forced_bot_decision: None,
            history: Vec::new(),
            resume: None,
        })
    }

    fn renderer(&self) -> Renderer<'_> {
        Renderer::new(&self.s, self.human, self.color)
    }

    fn style(&self) -> Style {
        Style::new(self.color)
    }

    // ----------------------------------------------------------------- output

    fn out(w: &mut dyn Write, msg: &str) {
        let _ = writeln!(w, "{msg}");
        let _ = w.flush();
    }

    fn info(&self, w: &mut dyn Write, msg: &str) {
        Self::out(w, &self.style().fg(&format!("  {msg}"), 110));
    }

    fn warn(&self, w: &mut dyn Write, msg: &str) {
        Self::out(w, &self.style().fg(&format!("  ✗ {msg}"), 203));
    }

    pub fn flush_events(&mut self, w: &mut dyn Write) {
        let total = self.s.events.as_ref().map_or(0, Vec::len);
        while self.printed < total {
            let idx = self.printed;
            self.printed += 1;
            let (visible, is_turn, formatted) = {
                let r = self.renderer();
                let e = &self.s.events.as_ref().unwrap()[idx];
                if r.visible_event(e) {
                    (true, e.kind == "turn", r.fmt_game_event(e))
                } else {
                    (false, false, String::new())
                }
            };
            if visible {
                if is_turn {
                    self.print_review(w);
                    Self::out(w, "");
                }
                Self::out(w, &formatted);
            }
        }
        self.print_review(w);
    }

    fn print_review(&mut self, w: &mut dyn Write) {
        if let Some(msg) = self.pending_review.take() {
            Self::out(w, &msg);
        }
    }

    pub fn apply(&mut self, a: &Action, why: Option<String>) -> Result<(), IllegalAction> {
        self.rec.act(&mut self.s, a, why)
    }

    pub fn show(
        &self,
        w: &mut dyn Write,
        vertex_ids: Option<&[usize]>,
        edge_ids: Option<&[usize]>,
        highlight: Option<&[usize]>,
    ) {
        if !self.show_board {
            return;
        }
        Self::out(w, "");
        Self::out(w, &self.renderer().screen(vertex_ids, edge_ids, highlight));
    }

    fn format_prompt(&self, prompt: &str) -> String {
        let st = self.style();
        let p = self.human;
        let tag = st.fg_bg_bold(&format!(" {} ", self.s.names[p]), 16, PLAYER_COLORS[p]);
        format!(
            "{tag} {} {} ",
            st.bold(prompt),
            st.fg_bold("›", PLAYER_COLORS[p])
        )
    }

    fn ask(
        &self,
        prompt: &str,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<String, Control> {
        let Some(raw) = read_line(prompt, &self.s) else {
            return Err(Control::Quit);
        };
        let line = raw.trim().to_string();
        if line.eq_ignore_ascii_case("undo") {
            return Err(Control::Undo);
        }
        Ok(line)
    }

    fn command<T, R, P>(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        prompt: &str,
        mut redraw: Option<R>,
        mut parse: Option<P>,
    ) -> Result<CommandOut<T>, Control>
    where
        R: FnMut(&Self, &mut dyn Write),
        P: FnMut(&Self, &[&str]) -> Option<T>,
    {
        loop {
            let line = self.ask(prompt, read_line)?;
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.is_empty() {
                continue;
            }
            if let Some(ref mut p) = parse
                && let Some(got) = p(self, &words)
            {
                return Ok(CommandOut::Parsed(got));
            }
            let cmd = words[0].to_ascii_lowercase();
            if let Some(ref mut rd) = redraw
                && matches!(cmd.as_str(), "b" | "board" | "map")
            {
                rd(self, w);
            } else if !self.common(w, read_line, &cmd, &words[1..])? {
                return Ok(CommandOut::Words(
                    words.into_iter().map(ToString::to_string).collect(),
                ));
            }
        }
    }

    fn match_player(&self, answer: &str, players: &[usize]) -> Option<usize> {
        if answer.is_empty() {
            return None;
        }
        let low = answer.to_ascii_lowercase();
        players
            .iter()
            .copied()
            .find(|&p| self.s.names[p].to_ascii_lowercase().starts_with(&low))
    }

    // ------------------------------------------------------------------- run

    /// Command string to replay this board with new dice.
    pub fn replay_cmd(&self) -> String {
        let opts = self.rec.options;
        let mut s = format!(
            "hexfield --seed {} --seat {} --opponents {}",
            self.seed,
            self.human + 1,
            self.s.n - 1
        );
        if opts.dice != DiceMode::Random {
            s.push_str(&format!(" --dice {}", opts.dice.as_str()));
        }
        if opts.layout != Layout::Random {
            s.push_str(&format!(" --layout {}", opts.layout.as_str()));
        }
        s
    }

    /// Persist the game record to disk (unless `--no-save` was given).
    pub fn save(&mut self, w: &mut dyn Write) {
        if !self.save_on {
            return;
        }
        let round = if self.s.turn > 0 {
            (self.s.turn - 1) / self.s.n + 1
        } else {
            0
        };
        self.rec
            .meta
            .insert("round".to_string(), Value::from(round as u64));
        if self.s.phase == Phase::Over {
            let fame: Vec<i32> = (0..self.s.n).map(|p| self.s.fame(p)).collect();
            self.rec.meta.insert(
                "result".to_string(),
                json!({
                    "winner": self.s.winner,
                    "fame": fame,
                    "rounds": round,
                    "human": self.human,
                }),
            );
            let coach_val = store::review_summary(&self.rec.reviews, self.human)
                .map(|rs| serde_json::to_value(rs).expect("review_summary serializes"))
                .unwrap_or(Value::Null);
            self.rec.meta.insert("coach".to_string(), coach_val);
        }
        if let Err(ex) = store::save_in(&self.home_dir, &self.gid, &mut self.rec, "", &Map::new()) {
            self.warn(w, &format!("couldn't save the game: {ex}"));
            self.save_on = false;
        }
    }

    pub fn banner(&self) -> String {
        let st = self.style();
        let art = [
            "   ╔═╗╔═╗╔╦╗╔═╗╔╗╔   ",
            "   ║  ╠═╣ ║ ╠═╣║║║   ",
            "   ╚═╝╩ ╩ ╩ ╩ ╩╝╚╝   ",
        ];
        let cols = [208u8, 178, 28];
        let mut lines: Vec<String> = art
            .iter()
            .zip(cols)
            .map(|(a, c)| st.fg_bold(a, c))
            .collect();
        lines.push(st.dim("   settle · trade · build · outthink the machines"));
        format!("\n{}\n", lines.join("\n"))
    }

    /// Run the interactive game loop reading from `reader` and writing to `writer`.
    pub fn run<R: BufRead, W: Write>(&mut self, reader: &mut R, writer: &mut W) {
        self.run_io(reader, writer);
    }

    /// Run the interactive game loop using `BufRead` + `Write`, printing prompts onto `writer`.
    pub fn run_io<R: BufRead, W: Write>(&mut self, reader: &mut R, writer: &mut W) {
        let writer_cell = std::cell::RefCell::new(writer);
        let color = self.color;
        let human = self.human;
        let mut read_line = |prompt: &str, state: &GameState| -> Option<String> {
            let st = Style::new(color);
            let tag = st.fg_bg_bold(
                &format!(" {} ", state.names[human]),
                16,
                PLAYER_COLORS[human],
            );
            let formatted = format!(
                "{tag} {} {} ",
                st.bold(prompt),
                st.fg_bold("›", PLAYER_COLORS[human])
            );
            {
                let mut w = writer_cell.borrow_mut();
                let _ = write!(w, "{formatted}");
                let _ = w.flush();
            }
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => None,
                Ok(_) => {
                    while line.ends_with('\n') || line.ends_with('\r') {
                        line.pop();
                    }
                    Some(line)
                }
            }
        };
        let mut proxy = RefCellWriter(&writer_cell);
        self.run_scripted(&mut proxy, &mut read_line);
    }

    /// Run the game loop with a scripted prompt callback receiving `(prompt, &GameState)`.
    pub fn run_scripted<F>(&mut self, w: &mut dyn Write, mut read_line: F)
    where
        F: FnMut(&str, &GameState) -> Option<String>,
    {
        let st = self.style();
        let you = PLAYER_COLOR_NAMES[self.human];
        Self::out(w, &self.banner());
        let order = {
            let r = self.renderer();
            (0..self.s.n)
                .map(|p| r.pname(p, None))
                .collect::<Vec<_>>()
                .join(" → ")
        };
        Self::out(
            w,
            &format!(
                "  You are {} (seat {}).  Turn order: {order}.",
                st.fg_bold(you, PLAYER_COLORS[self.human]),
                self.human + 1
            ),
        );
        for (p, seat) in self.rec.seats.iter().enumerate() {
            if !seat.is_human() {
                let level = seat.level.as_deref().unwrap_or("hard");
                let style = seat.style.as_deref().unwrap_or("balanced");
                let pname = self.renderer().pname(p, Some(9));
                Self::out(
                    w,
                    &format!(
                        "   {pname} {level:<7}{}",
                        st.dim(&format!("{style}: {}", style_note(style)))
                    ),
                );
            }
        }
        let opts = self.rec.options;
        let mut extras = Vec::new();
        if opts.dice == DiceMode::Balanced {
            extras.push("balanced dice");
        }
        if opts.layout == Layout::Beginner {
            extras.push("beginner board");
        }
        if self.s.special_build {
            extras.push("special building phase after every turn");
        }
        if !extras.is_empty() {
            Self::out(w, &format!("  {}", extras.join(" · ")));
        }
        Self::out(
            w,
            &format!(
                "  Type {} for commands, {} for engine advice.",
                st.bold("help"),
                st.bold("hint")
            ),
        );
        if !self.rec.entries.is_empty() {
            self.info(w, &format!("resumed at turn {}", self.s.turn));
            for line in self.renderer().recent_log(8) {
                Self::out(w, &line);
            }
        }
        loop {
            if self.s.phase == Phase::Over {
                self.game_over(w);
                self.save(w);
                break;
            }
            if let Err(Control::Quit) = self.step_scripted(w, &mut read_line) {
                self.save(w);
                let how = if self.save_on {
                    format!("\n  Pick it up again with: hexfield --resume {}", self.gid)
                } else {
                    String::new()
                };
                Self::out(w, &format!("\n  Bye!{how}"));
                break;
            }
        }
    }

    /// Execute one decision step (human, bot, or replayed bot offer).
    pub fn step_scripted(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let p = self.s.actor();
        let res = if self.resume.is_some() {
            self.replay_offer(w, read_line)
        } else if p == self.human {
            self.human_turn_step_scripted(w, read_line)
        } else {
            self.ai_step(w, read_line, p)
        };
        match res {
            Ok(()) => {}
            Err(Control::Undo) => {
                self.undo(w);
            }
            Err(Control::Quit) => return Err(Control::Quit),
        }
        self.flush_events(w);
        if p == self.human || self.s.phase == Phase::Over {
            self.save(w);
        }
        Ok(())
    }

    // -------------------------------------------------------------------- AI

    fn ai_step(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        p: usize,
    ) -> Result<(), Control> {
        let (decision, why) = if let Some(forced) = self.forced_bot_decision.take() {
            forced
        } else {
            self.agents[p].as_mut().expect("bot seat").decide(&self.s)
        };
        match decision {
            Decision::Propose { give, get } => {
                if self.s.can_afford(self.human, &get) {
                    self.snapshot(Some(ResumeOffer {
                        proposer: p,
                        give,
                        get,
                        why: why.clone(),
                    }));
                }
                self.bot_offer(w, read_line, p, give, get, &why)?;
                Ok(())
            }
            Decision::Action(a) => {
                let pub_why = if !matches!(a, Action::Roll | Action::End) {
                    Some(public_reason(&why))
                } else {
                    None
                };
                self.apply(&a, pub_why).unwrap_or_else(|e| {
                    panic!("bot {} produced illegal action {a:?}: {e}", self.s.names[p])
                });
                self.flush_events(w);
                if self.reason_on && !why.is_empty() && !matches!(a, Action::Roll | Action::End) {
                    self.reason(w, &why);
                } else {
                    self.last_reason.clear();
                }
                if self.delay > 0.0
                    && let Ok(dur) = Duration::try_from_secs_f64(self.delay)
                {
                    std::thread::sleep(dur);
                }
                Ok(())
            }
        }
    }

    fn replay_offer(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let offer = self.resume.take().expect("resume offer present");
        self.snapshot(Some(offer.clone()));
        self.bot_offer(
            w,
            read_line,
            offer.proposer,
            offer.give,
            offer.get,
            &offer.why,
        )
    }

    fn bot_offer(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        p: usize,
        give: [i32; 5],
        get: [i32; 5],
        why: &str,
    ) -> Result<(), Control> {
        let st = self.style();
        Self::out(
            w,
            &format!(
                " {} {} offers {} for {}",
                st.fg_bold("⇄", PLAYER_COLORS[p]),
                self.s.names[p],
                fmt_cards(&give),
                fmt_cards(&get)
            ),
        );
        if self.reason_on {
            self.reason(w, why);
        }

        let human = self.human;
        let color = self.color;
        let review_on = self.review_on;
        let review_at = self
            .history
            .last()
            .map_or(self.rec.entries.len(), |h| h.rec_len);
        let mut counter_action: Option<Action> = None;
        let mut applied_action: Option<Action> = None;
        let mut recorded_review: Option<(String, ReviewRow, Value)> = None;
        let w_cell = std::cell::RefCell::new(w);

        let res = {
            // Split-borrow `self.s`, `self.agents`, and `self.coach` across the proposal callbacks.
            let s = &mut self.s;
            let agents = &mut self.agents;
            let coach = &mut self.coach;

            let mut ask_human = |st_ref: &mut GameState,
                                 ag: &mut [Option<AIPlayer>],
                                 q: usize,
                                 proposer: usize,
                                 g: [i32; 5],
                                 t: [i32; 5]|
             -> Result<HumanReply, Control> {
                let mut proxy = RefCellWriter(&w_cell);
                let (reply, trade_act, rev) = ask_trade_impl(
                    st_ref, ag, coach, human, color, review_on, review_at, &mut proxy, read_line,
                    q, proposer, g, t,
                )?;
                if let Some(a) = trade_act {
                    counter_action = Some(a);
                }
                if let Some(r) = rev {
                    recorded_review = Some(r);
                }
                Ok(reply)
            };

            let mut on_reply = |st_ref: &GameState, q: usize, ok: bool, _gain: Option<f64>| {
                if q != human {
                    let word = if ok { "accepts" } else { "declines" };
                    let mut w_ref = w_cell.borrow_mut();
                    let _ = writeln!(
                        w_ref,
                        "{}",
                        st.dim(&format!("     {} {word}", st_ref.names[q]))
                    );
                    let _ = w_ref.flush();
                }
            };

            let mut on_counter =
                |st_ref: &GameState, q: usize, g2: [i32; 5], t2: [i32; 5], ok: bool| {
                    let word = if ok { "accepts" } else { "declines" };
                    let mut w_ref = w_cell.borrow_mut();
                    let _ = writeln!(
                        w_ref,
                        "{}",
                        st.dim(&format!(
                            "     {} counters: {} for {} - {} {word}",
                            st_ref.names[q],
                            fmt_cards(&t2),
                            fmt_cards(&g2),
                            st_ref.names[p]
                        ))
                    );
                    let _ = w_ref.flush();
                };

            let mut apply_fn = |st_ref: &mut GameState, a: &Action| -> Result<(), Control> {
                st_ref
                    .apply(a)
                    .unwrap_or_else(|e| panic!("agreed trade {a:?} failed: {e}"));
                applied_action = Some(a.clone());
                Ok(())
            };

            resolve_proposal_with(
                s,
                agents,
                p,
                give,
                get,
                Some(&mut ask_human),
                Some(&mut on_reply),
                Some(&mut on_counter),
                &mut apply_fn,
            )
        };
        let w = w_cell.into_inner();
        res?;
        if let Some((msg, row, val)) = recorded_review {
            self.pending_review = Some(msg);
            self.reviews.push(row);
            self.rec.reviews.push(val);
        }
        if let Some(a) = counter_action.or(applied_action) {
            self.rec.entries.push(Entry::Action {
                action: a,
                why: None,
            });
        }
        self.flush_events(w);
        Ok(())
    }

    fn reason(&mut self, w: &mut dyn Write, why: &str) {
        if !self.last_reason.contains(why) {
            let why_you = second_person(why, &self.s.names[self.human]);
            Self::out(
                w,
                &self.style().fg_italic(&format!("     ↳ {why_you}"), 245),
            );
        }
        self.last_reason = why.to_string();
    }

    // ------------------------------------------------------------------ undo

    /// Save a snapshot before a human decision so `undo` can return here.
    pub fn snapshot(&mut self, resume: Option<ResumeOffer>) {
        let agents = self
            .agents
            .iter()
            .map(|a| a.as_ref().map(AIPlayer::save_state))
            .collect();
        self.history.push(UndoSnapshot {
            state: self.s.clone_full(),
            agents,
            nrev: self.reviews.len(),
            resume,
            rec_len: self.rec.entries.len(),
        });
        self.rec.mark(self.human, "", None);
    }

    /// Undo back to the previous human decision while keeping drawn dice/cards fixed via `SharedLuck`.
    pub fn undo(&mut self, w: &mut dyn Write) -> bool {
        if self.history.len() < 2 {
            self.warn(w, "nothing to undo");
            if let Some(last) = self.history.pop() {
                self.resume = last.resume;
                self.rec.truncate(last.rec_len);
            }
            return false;
        }
        if self.rec.undos_left() == 0 {
            self.warn(
                w,
                &format!(
                    "undo limit reached ({} per game)",
                    crate::record::MAX_UNDOS_PER_GAME
                ),
            );
            if let Some(last) = self.history.pop() {
                self.resume = last.resume;
                self.rec.truncate(last.rec_len);
            }
            return false;
        }
        self.shown = None;
        self.history.pop();
        let snap = self.history.pop().expect("len >= 2");
        self.resume = snap.resume;
        self.rec.truncate(snap.rec_len);
        self.rec.record_undo();
        self.s = snap.state;
        for (a, saved) in self.agents.iter_mut().zip(snap.agents) {
            if let (Some(agent), Some(st)) = (a.as_mut(), saved) {
                agent.restore_state(st);
            }
        }
        self.reviews.truncate(snap.nrev);
        self.pending_review = None;
        self.printed = self.s.events.as_ref().map_or(0, Vec::len);
        let left = self.rec.undos_left();
        let rem = match left {
            0 => "no undos left".to_string(),
            1 => "1 undo left".to_string(),
            n => format!("{n} undos left"),
        };
        self.info(
            w,
            &format!(
                "undone - back to turn {} ({}) · {rem}",
                self.s.turn,
                self.s.phase.as_str().replace('_', " ")
            ),
        );
        true
    }

    // ---------------------------------------------------------------- review

    fn report(&mut self, mine: f64, best: f64, best_desc: &str, label: &str, cmd: Option<&str>) {
        let at = self
            .history
            .last()
            .map_or(self.rec.entries.len(), |h| h.rec_len);
        let (msg, row, val) = build_review(
            self.color,
            self.human,
            self.s.turn,
            self.s.phase,
            at,
            mine,
            best,
            best_desc,
            label,
            cmd,
        );
        self.pending_review = Some(msg);
        self.reviews.push(row);
        self.rec.reviews.push(val);
    }

    fn trivial(&self, a: &Action) -> bool {
        let s = &self.s;
        let p = self.human;
        match s.phase {
            Phase::PreRoll => !s.playable(p, RANGER),
            Phase::Main | Phase::Special if matches!(a, Action::End) => s
                .legal_actions(true)
                .iter()
                .all(|x| matches!(x, Action::End)),
            Phase::SetupTrail | Phase::FreeTrails => s.legal_actions(false).len() <= 1,
            _ => false,
        }
    }

    fn review_action(&mut self, a: &Action, times: usize) {
        if !self.review_on || self.trivial(a) {
            return;
        }
        let mut base = self.s.clone_full();
        base.floor_trade_belief(self.human, a);
        let Some(best_opt) = self.coach.best_value(&base) else {
            return;
        };
        let same = times == 1
            && (best_opt.step.as_action() == Some(a)
                || matches!(best_opt.step, PlanStep::Macro { .. })
                    && best_opt.step.first_action() == *a);
        let mine = if same {
            best_opt.score
        } else {
            let mut t = base;
            for _ in 0..times.saturating_sub(1) {
                if t.apply(a).is_err() {
                    return;
                }
            }
            let Some(val) = self.coach.try_value_of_action(&t, a) else {
                return;
            };
            val
        };
        let desc = if self.s.phase == Phase::Main && best_opt.why.starts_with("plan:") {
            best_opt.why.get(6..).unwrap_or("").to_string()
        } else {
            self.option_text(&best_opt.step, &best_opt.why)
        };
        let mut label = describe_action(&self.s, a);
        if times > 1 {
            label.push_str(&format!(" ×{times}"));
        }
        let cmd = self.command_for(&best_opt.step);
        self.report(mine, best_opt.score, &desc, &label, cmd.as_deref());
    }

    fn option_text(&self, step: &PlanStep, why: &str) -> String {
        let ph = self.s.phase;
        if ph == Phase::Main
            || (!why.is_empty()
                && matches!(
                    ph,
                    Phase::SetupSettle | Phase::SetupTrail | Phase::Bandit | Phase::PreRoll
                ))
        {
            return why.to_string();
        }
        let d = describe(&self.s, step);
        if why.is_empty() || why == d {
            d
        } else {
            format!("{d} - {why}")
        }
    }

    /// Return the CLI command to type for the first step of `step`, if any.
    pub fn command_for(&self, step: &PlanStep) -> Option<String> {
        let a = step.first_action();
        let bare = matches!(
            self.s.phase,
            Phase::SetupSettle | Phase::SetupTrail | Phase::FreeTrails
        );
        match a {
            Action::Settle(v) => Some(if bare {
                format!("{v}")
            } else {
                format!("v {v}")
            }),
            Action::Trail(e) => Some(if bare {
                format!("{e}")
            } else {
                format!("tr {e}")
            }),
            Action::Town(v) => Some(if bare {
                format!("{v}")
            } else {
                format!("tn {v}")
            }),
            Action::BuyVenture => Some("vn".to_string()),
            Action::PlayRanger => Some("rg".to_string()),
            Action::PlayPathfinder => Some("pf".to_string()),
            Action::Roll | Action::RollForced(_) => Some("r".to_string()),
            Action::End => Some("e".to_string()),
            Action::PlayHoard(r) => Some(format!("hoard {}", RES_NAMES[r])),
            Action::PlayWindfall(r1, r2) => {
                Some(format!("windfall {} {}", RES_NAMES[r1], RES_NAMES[r2]))
            }
            Action::Bank { give, get } => Some(format!("t {} {}", RES_NAMES[give], RES_NAMES[get])),
            Action::Discard(counts) => Some(
                counts
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| **c > 0)
                    .map(|(r, c)| format!("{c} {}", RES_NAMES[r]))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            Action::Bandit { hex, victim } => {
                let mut out = self.s.board.hex_label(hex);
                if let Some(v) = victim
                    && let Some(name) = self.s.names.get(v)
                {
                    out.push(' ');
                    out.push_str(&name.to_ascii_lowercase());
                }
                Some(out)
            }
            Action::Trade { .. } | Action::EndFreeTrails => None,
        }
    }

    // ----------------------------------------------------------------- human

    /// Execute one human turn step (snapshots for undo and handles `Undo` locally).
    pub fn human_turn_step_scripted(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let ph = self.s.phase;
        self.snapshot(None);
        let res = match ph {
            Phase::SetupSettle => self.human_setup_settle(w, read_line),
            Phase::SetupTrail => self.human_setup_trail(w, read_line),
            Phase::Discard => self.human_discard(w, read_line),
            Phase::Bandit => self.human_bandit_scripted(w, read_line),
            Phase::FreeTrails => self.human_free_trail(w, read_line),
            Phase::PreRoll | Phase::Main | Phase::Special => self.human_main_scripted(w, read_line),
            Phase::Over => Ok(()),
        };
        match res {
            Ok(()) => Ok(()),
            Err(Control::Undo) => {
                self.undo(w);
                Ok(())
            }
            Err(Control::Quit) => Err(Control::Quit),
        }
    }

    fn common(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        cmd: &str,
        args: &[&str],
    ) -> Result<bool, Control> {
        match cmd {
            "q" | "quit" | "exit" => {
                if self
                    .ask("really quit? [y/n]", read_line)?
                    .to_ascii_lowercase()
                    .starts_with('y')
                {
                    return Err(Control::Quit);
                }
                Ok(true)
            }
            "help" | "?" => {
                Self::out(w, &help_text());
                Ok(true)
            }
            "b" | "board" | "map" => {
                self.show(w, None, None, None);
                Ok(true)
            }
            "ids" => {
                let all: Vec<usize> = (0..self.s.board.vertex_count()).collect();
                self.show(w, Some(&all), None, None);
                Ok(true)
            }
            "h" | "hint" => {
                self.hint(w);
                Ok(true)
            }
            "eval" => {
                self.eval_cmd(w);
                Ok(true)
            }
            "stats" => {
                self.stats_cmd(w);
                Ok(true)
            }
            "log" => {
                let k = args
                    .first()
                    .filter(|a| is_ascii_digits(a))
                    .and_then(|a| a.parse::<usize>().ok())
                    .unwrap_or(25);
                for line in self.renderer().recent_log(k) {
                    Self::out(w, &line);
                }
                Ok(true)
            }
            "cost" | "costs" => {
                Self::out(
                    w,
                    "  trail: timber+clay · village: timber+clay+wool+grain · town: 2 grain+3 stone · venture: wool+grain+stone",
                );
                Ok(true)
            }
            "review" => {
                self.review_on = self.toggle(w, "post-move review", "review", self.review_on, args);
                Ok(true)
            }
            "reason" | "reasoning" => {
                self.reason_on = self.toggle(w, "bot reasoning", "reason", self.reason_on, args);
                Ok(true)
            }
            "undo" => Err(Control::Undo),
            _ => Ok(false),
        }
    }

    fn toggle(
        &self,
        w: &mut dyn Write,
        what: &str,
        cmd: &str,
        mut on: bool,
        args: &[&str],
    ) -> bool {
        let arg = args
            .first()
            .map(|a| a.to_ascii_lowercase())
            .unwrap_or_default();
        if arg == "on" || arg == "off" {
            on = arg == "on";
        } else if !arg.is_empty() {
            self.warn(w, &format!("usage: {cmd} on|off"));
        }
        let suffix = if arg.is_empty() {
            format!("  ({cmd} on|off to change)")
        } else {
            String::new()
        };
        self.info(
            w,
            &format!("{what} is {}{suffix}", if on { "on" } else { "off" }),
        );
        on
    }

    fn hint(&mut self, w: &mut dyn Write) {
        let t0 = Instant::now();
        let ranked = self.coach.analyze(&self.s, 5);
        if ranked.is_empty() {
            self.info(w, "no options to analyse");
            return;
        }
        let st = self.style();
        let best = ranked[0].score;
        Self::out(
            w,
            &st.bold(&format!(
                "  Engine options ({:.1}s):",
                t0.elapsed().as_secs_f64()
            )),
        );
        let cmds: Vec<String> = ranked
            .iter()
            .map(|opt| self.command_for(&opt.step).unwrap_or_default())
            .collect();
        let cw = cmds.iter().map(|c| c.chars().count()).max().unwrap_or(0) + 2;
        let indent = 13 + cw + 2;
        let wrap_w = 30.max(term_width().saturating_sub(1 + indent));
        for (i, (opt, cmd)) in ranked.iter().zip(&cmds).enumerate() {
            let d = best - opt.score;
            let tag = if i == 0 {
                st.fg_bold("best", 46)
            } else {
                st.fg(&format!("−{d:.2}"), if d < 0.5 { 220 } else { 208 })
            };
            let arrow = if cmd.is_empty() {
                String::new()
            } else {
                st.fg_bold(&format!("→ {cmd}"), 117)
            };
            let text = self.option_text(&opt.step, &opt.why);
            let lines = wrap_text(&text, wrap_w);
            Self::out(
                w,
                &format!(
                    "   {}. {} {}{}",
                    i + 1,
                    pad(&tag, 6),
                    pad(&arrow, cw + 2),
                    lines[0]
                ),
            );
            let pad_str = " ".repeat(indent);
            for more in &lines[1..] {
                Self::out(w, &format!("{pad_str}{more}"));
            }
        }
    }

    fn eval_cmd(&self, w: &mut dyn Write) {
        let view = AIPlayer::view(&self.s, self.human);
        let vals = self.coach.ev.values(&view, self.human);
        let st = self.style();
        let r = self.renderer();
        Self::out(
            w,
            &st.bold("  Engine evaluation (fame-equivalents, your point of view):"),
        );
        let top = vals
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            .max(1.0);
        for (p, &val) in vals.iter().enumerate() {
            let prod = self.coach.ev.production(&self.s, p);
            let bar_len = (val.max(0.0) / top * 24.0) as usize;
            let bar = st.fg(&"█".repeat(bar_len), PLAYER_COLORS[p]);
            let pips_str = (0..5)
                .map(|res| format!("{}{:>2}", RES_ABBR[res], prod[res] as i32))
                .collect::<Vec<_>>()
                .join(" ");
            let total_pips = prod.iter().sum::<f64>() as i32;
            Self::out(
                w,
                &format!(
                    "   {} {val:5.2} {} pips/36: {pips_str}  (={total_pips})",
                    r.pname(p, Some(8)),
                    pad(&bar, 25)
                ),
            );
        }
        Self::out(
            w,
            &st.dim("   pips = expected cards per 36 rolls (bandit-blocked hexes excluded)"),
        );
    }

    fn stats_cmd(&self, w: &mut dyn Write) {
        let hist = &self.s.roll_hist;
        let total: u32 = hist.iter().sum();
        let st = self.style();
        Self::out(
            w,
            &st.bold(&format!("  Dice ({total} rolls)  actual vs expected")),
        );
        for t in 2u8..=12 {
            let p = if t == 7 { 6 } else { pips(t) };
            let exp = p as f64 / 36.0 * total as f64;
            let bar = "█".repeat(hist[t as usize] as usize);
            Self::out(
                w,
                &format!(
                    "   {t:>2} {:>3} {exp:5.1}  {}",
                    hist[t as usize],
                    st.fg(&bar, if t == 7 { 160 } else { 75 })
                ),
            );
        }
    }

    fn act(&mut self, a: &Action, times: usize) -> Result<(), IllegalAction> {
        let mut t = self.s.clone_full();
        for _ in 0..times {
            t.apply(a)?;
        }
        self.review_action(a, times);
        for _ in 0..times {
            self.apply(a, None)?;
        }
        Ok(())
    }

    fn spot_list(&self, w: &mut dyn Write, legal: &[usize], top: usize) {
        if legal.is_empty() {
            return;
        }
        let b = &self.s.board;
        let mut best: Vec<usize> = legal.to_vec();
        best.sort_by_key(|&v| (std::cmp::Reverse(b.vertex_total_pips[v]), v));
        best.truncate(top);
        let items: Vec<String> = best
            .iter()
            .map(|&v| {
                format!(
                    "{v:>2}: {} = {} pips",
                    b.describe_vertex(v),
                    b.vertex_total_pips[v]
                )
            })
            .collect();
        let colw = items.iter().map(|x| x.chars().count()).max().unwrap_or(0) + 3;
        let per = (term_width().saturating_sub(4) / colw).clamp(1, 2);
        let more = if legal.len() > best.len() {
            format!(" (top {} of {})", best.len(), legal.len())
        } else {
            String::new()
        };
        Self::out(
            w,
            &self.style().bold(&format!("  Open spots by pips{more}:")),
        );
        for chunk in items.chunks(per) {
            let line: String = chunk
                .iter()
                .map(|x| format!("{x:<colw$}"))
                .collect::<String>();
            Self::out(w, &format!("   {}", line.trim_end()));
        }
    }

    fn pick_spot(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        prompt: &str,
        spot: SpotKind,
        legal: &[usize],
    ) -> Result<usize, Control> {
        let redraw = |g: &Self, out: &mut dyn Write| match spot {
            SpotKind::Vertex => {
                g.show(out, Some(legal), None, None);
                g.spot_list(out, legal, 8);
            }
            SpotKind::Edge => {
                g.show(out, None, Some(legal), None);
            }
        };
        redraw(self, w);
        loop {
            let out = self.command::<(), _, fn(&Self, &[&str]) -> Option<()>>(
                w,
                read_line,
                prompt,
                Some(redraw),
                None,
            )?;
            let CommandOut::Words(words) = out else {
                unreachable!()
            };
            let cmd = &words[0];
            if is_ascii_digits(cmd)
                && let Ok(id) = cmd.parse::<usize>()
                && legal.contains(&id)
            {
                return Ok(id);
            }
            self.warn(
                w,
                &format!("pick one of the highlighted {} ids", spot.name()),
            );
        }
    }

    // ----------------------------------------------------------------- setup

    fn human_setup_settle(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let which = if self.s.setup_idx < self.s.n {
            "first"
        } else {
            "second"
        };
        let legal = self.s.legal_villages(self.human, true);
        let v = self.pick_spot(
            w,
            read_line,
            &format!("place your {which} village (vertex id)"),
            SpotKind::Vertex,
            &legal,
        )?;
        self.info(
            w,
            &format!("vertex {v}: {}", self.s.board.describe_vertex(v)),
        );
        self.act(&Action::Settle(v), 1)
            .unwrap_or_else(|e| panic!("setup settle {v} failed: {e}"));
        Ok(())
    }

    fn human_setup_trail(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let legal = self.s.legal_setup_trails(self.human);
        let e = self.pick_spot(
            w,
            read_line,
            "place a trail next to it (edge id)",
            SpotKind::Edge,
            &legal,
        )?;
        self.act(&Action::Trail(e), 1)
            .unwrap_or_else(|err| panic!("setup trail {e} failed: {err}"));
        Ok(())
    }

    fn human_free_trail(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let legal = self.s.legal_trails(self.human);
        if legal.is_empty() {
            self.act(&Action::EndFreeTrails, 1)
                .unwrap_or_else(|err| panic!("end free trails failed: {err}"));
            return Ok(());
        }
        let e = self.pick_spot(
            w,
            read_line,
            &format!(
                "pathfinder: place a free trail ({} left)",
                self.s.free_trails
            ),
            SpotKind::Edge,
            &legal,
        )?;
        self.act(&Action::Trail(e), 1)
            .unwrap_or_else(|err| panic!("free trail {e} failed: {err}"));
        Ok(())
    }

    // ------------------------------------------------------ discard / bandit

    fn human_discard(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        let k = *self.s.discards.get(&self.human).unwrap_or(&0);
        let hand = self.s.hands[self.human];
        Self::out(w, "");
        Self::out(w, &format!("  {}", self.renderer().hand_chips(&hand)));
        let prompt = format!("a 7! discard {k} cards (e.g. '2 timber stone')");
        let counts = loop {
            // Cards first: 'c t t' is clay, timber, timber here, not a command.
            let out = self.command(
                w,
                read_line,
                &prompt,
                None::<fn(&Self, &mut dyn Write)>,
                Some(|_: &Self, words: &[&str]| parse_cards(words.iter().copied())),
            )?;
            match out {
                CommandOut::Words(_) => {
                    self.warn(w, "couldn't parse that - try e.g. 'timber 2 stone'");
                }
                CommandOut::Parsed(counts) => {
                    let sum: i64 = counts.iter().map(|&c| i64::from(c)).sum();
                    if sum != i64::from(k) {
                        self.warn(
                            w,
                            &format!(
                                "that's {}, need exactly {k}",
                                plural(
                                    usize::try_from(sum.max(0)).unwrap_or(usize::MAX),
                                    "card",
                                    None
                                )
                            ),
                        );
                    } else if (0..5).any(|r| counts[r] < 0 || counts[r] > hand[r]) {
                        self.warn(w, "you don't have those cards");
                    } else {
                        break counts;
                    }
                }
            }
        };
        if self.review_on {
            let ranked = self.coach.rank_discards(&self.s, self.human, Some(counts));
            if ranked.len() >= 2 {
                let (best_v, best_c) = ranked[0];
                let (mine_v, _) = ranked[1];
                self.report(
                    mine_v,
                    best_v,
                    &format!("discard {}", fmt_cards(&best_c)),
                    &format!("discard {}", fmt_cards(&counts)),
                    None,
                );
            }
        }
        self.apply(&Action::Discard(counts), None)
            .unwrap_or_else(|e| panic!("discard {counts:?} failed: {e}"));
        Ok(())
    }

    fn bandit_table(&self, w: &mut dyn Write) {
        let s = &self.s;
        let b = &s.board;
        let me = self.human;
        let st = self.style();
        let mut rows: Vec<(bool, i32, usize, BTreeMap<usize, i32>)> = Vec::new();
        for h in 0..b.hex_count() {
            if h == s.bandit {
                continue;
            }
            let mut hex_pips: BTreeMap<usize, i32> = BTreeMap::new();
            for &v in &b.hex_vertices[h] {
                if let Some(owner) = s.v_owner[v] {
                    let add = i32::from(pips(b.hex_number[h])) * i32::from(s.v_level[v]);
                    *hex_pips.entry(owner).or_insert(0) += add;
                }
            }
            if !hex_pips.is_empty() {
                let others: i32 = hex_pips
                    .iter()
                    .filter(|(q, _)| **q != me)
                    .map(|(_, &n)| n)
                    .sum();
                rows.push((hex_pips.contains_key(&me), -others, h, hex_pips));
            }
        }
        if rows.is_empty() {
            return;
        }
        rows.sort_by_key(|(mine, neg_others, h, _)| (*mine, *neg_others, *h));
        let mut what: HashMap<usize, String> = HashMap::new();
        let mut blocks: HashMap<usize, String> = HashMap::new();
        let mut robs: HashMap<usize, String> = HashMap::new();
        for (_, _, h, hex_pips) in &rows {
            let res = b.hex_resource[*h];
            let w_str = if res == BADLANDS {
                "badlands".to_string()
            } else {
                format!("{:>2} {}", b.hex_number[*h], RES_NAMES[res])
            };
            what.insert(*h, w_str);
            let blk = hex_pips
                .iter()
                .filter(|(q, _)| **q != me)
                .map(|(&q, &n)| format!("{} {n}", s.names[q]))
                .collect::<Vec<_>>()
                .join(", ");
            blocks.insert(*h, if blk.is_empty() { "-".to_string() } else { blk });
            let rb = s
                .bandit_targets(me, *h)
                .into_iter()
                .map(|q| {
                    format!(
                        "{} ({})",
                        s.names[q],
                        plural(s.hand_size(q).max(0) as usize, "card", None)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            robs.insert(*h, if rb.is_empty() { "-".to_string() } else { rb });
        }
        let ww = what.values().map(|x| x.chars().count()).max().unwrap_or(0) + 2;
        let bw = blocks
            .values()
            .map(|x| x.chars().count())
            .max()
            .unwrap_or(0);
        let rw = robs.values().map(|x| x.chars().count()).max().unwrap_or(0);
        let hex_hdr_w = ww + 1;
        Self::out(
            w,
            &st.bold(&format!(
                "  Bandit: {:<hex_hdr_w$} {:<bw$}  can rob",
                "hex", "blocks (pips)"
            )),
        );
        for (mine, _, h, hex_pips) in &rows {
            let line = format!(
                "  {:8}{} {:<ww$} {:<bw$}  ",
                "",
                b.hex_label(*h),
                what[h],
                blocks[h]
            );
            if *mine {
                let left = format!("{line}{:<rw$}", robs[h]);
                Self::out(
                    w,
                    &format!(
                        "{}{}",
                        st.dim(&left),
                        st.fg(&format!("  ✗ blocks you ({})", hex_pips[&me]), 203)
                    ),
                );
            } else {
                Self::out(w, &format!("{line}{}", robs[h]));
            }
        }
    }

    /// Prompt the human to move the bandit and choose a victim if more than one is adjacent.
    pub fn human_bandit_scripted(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        self.show(w, None, None, None);
        self.bandit_table(w);
        let (h, extra_arg) = loop {
            let out = self.command::<(), _, fn(&Self, &[&str]) -> Option<()>>(
                w,
                read_line,
                "move the bandit: hex letter [victim name]",
                None::<fn(&Self, &mut dyn Write)>,
                None,
            )?;
            let CommandOut::Words(words) = out else {
                unreachable!()
            };
            if let Some(hex) = self.s.board.hex_from_label(&words[0])
                && hex != self.s.bandit
            {
                break (hex, words.get(1).cloned());
            }
            self.warn(
                w,
                "give a hex letter from the board (not the bandit's current hex)",
            );
        };
        let vics = self.s.bandit_targets(self.human, h);
        let mut victim = vics.first().copied();
        if vics.len() > 1 {
            let opts = vics
                .iter()
                .map(|&v| {
                    format!(
                        "{} ({})",
                        self.s.names[v],
                        plural(self.s.hand_size(v).max(0) as usize, "card", None)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            victim = extra_arg
                .as_deref()
                .and_then(|a| self.match_player(a, &vics));
            if let Some(ref arg) = extra_arg
                && victim.is_none()
            {
                self.warn(
                    w,
                    &format!("{arg} isn't next to {}", self.s.board.hex_label(h)),
                );
            }
            let prompt = format!("steal from whom? {opts}");
            while victim.is_none() {
                let out = self.command(
                    w,
                    read_line,
                    &prompt,
                    None::<fn(&Self, &mut dyn Write)>,
                    Some(|g: &Self, words: &[&str]| g.match_player(words[0], &vics)),
                )?;
                match out {
                    CommandOut::Parsed(v) => victim = Some(v),
                    CommandOut::Words(_) => {
                        let names = vics
                            .iter()
                            .map(|&v| self.s.names[v].as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        self.warn(w, &format!("type a name: {names}"));
                    }
                }
            }
        }
        self.act(&Action::Bandit { hex: h, victim }, 1)
            .unwrap_or_else(|e| panic!("bandit ({h}, {victim:?}) failed: {e}"));
        Ok(())
    }

    // ------------------------------------------------------------- main turn

    /// Handle pre-roll, main phase, or 5-6p special building phase for the human player.
    pub fn human_main_scripted(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    ) -> Result<(), Control> {
        if self.s.phase == Phase::PreRoll && self.autoroll && !self.s.playable(self.human, RANGER) {
            self.apply(&Action::Roll, None)
                .unwrap_or_else(|e| panic!("auto-roll failed: {e}"));
            self.flush_events(w);
            return Ok(());
        }
        if self.s.phase == Phase::PreRoll || self.shown != Some((self.s.turn, self.s.current)) {
            self.show(w, None, None, None);
            self.shown = Some((self.s.turn, self.s.current));
        }
        let prompt = match self.s.phase {
            Phase::PreRoll => "roll (r) or play a ranger (rg)".to_string(),
            Phase::Special => format!(
                "special building phase after {}'s turn: build, or pass (e)",
                self.s.names[self.s.current]
            ),
            _ => "your move".to_string(),
        };
        if matches!(self.s.phase, Phase::Main | Phase::Special) {
            Self::out(w, &self.renderer().build_status(self.human));
        }
        loop {
            let out = self.command::<(), _, fn(&Self, &[&str]) -> Option<()>>(
                w,
                read_line,
                &prompt,
                None::<fn(&Self, &mut dyn Write)>,
                None,
            )?;
            let CommandOut::Words(words) = out else {
                unreachable!()
            };
            let cmd = words[0].to_ascii_lowercase();
            let arg_refs: Vec<&str> = words[1..].iter().map(String::as_str).collect();
            let parsed = match self.parse_main(w, read_line, &cmd, &arg_refs) {
                Ok(Some(c)) => c,
                Ok(None) => continue,
                Err(MainErr::Illegal(ex)) => {
                    self.warn(w, &ex.to_string());
                    continue;
                }
                Err(MainErr::Ctrl(c)) => return Err(c),
            };
            let redraw_action = match parsed {
                MainCmd::Offer { give, get } => {
                    self.human_offer(w, read_line, give, get)?;
                    return Ok(());
                }
                MainCmd::Repeat(times, a) => {
                    if let Err(ex) = self.act(&a, times) {
                        self.warn(w, &ex.to_string());
                        continue;
                    }
                    a
                }
                MainCmd::Action(a) => {
                    if let Err(ex) = self.act(&a, 1) {
                        self.warn(w, &ex.to_string());
                        continue;
                    }
                    a
                }
            };
            if matches!(
                redraw_action,
                Action::Settle(_)
                    | Action::Town(_)
                    | Action::Trail(_)
                    | Action::PlayRanger
                    | Action::PlayPathfinder
            ) && matches!(self.s.phase, Phase::Main | Phase::Special)
            {
                self.flush_events(w);
                self.show(w, None, None, None);
            }
            return Ok(());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        kind: &str,
        noun: &str,
        legal: &[usize],
        args: &[&str],
        none_left: &str,
    ) -> Result<Option<Action>, MainErr> {
        if !matches!(self.s.phase, Phase::Main | Phase::Special) {
            return Err(IllegalAction::new("roll first").into());
        }
        let spot = if kind == "trail" {
            SpotKind::Edge
        } else {
            SpotKind::Vertex
        };
        let raw_id = if args.is_empty() {
            if legal.is_empty() {
                return Err(IllegalAction::new(none_left).into());
            }
            if kind == "town" && legal.len() == 1 {
                return Ok(Some(Action::Town(legal[0])));
            }
            match spot {
                SpotKind::Edge => self.show(w, None, Some(legal), None),
                SpotKind::Vertex => {
                    self.show(w, Some(legal), None, None);
                    if kind == "settle" {
                        self.spot_list(w, legal, 8);
                    }
                }
            }
            let ans = self.ask(
                &format!("{noun} at ({} id, blank to cancel)", spot.name()),
                read_line,
            )?;
            if ans.is_empty() {
                return Ok(None);
            }
            ans
        } else {
            args[0].to_string()
        };
        let last = if kind == "trail" {
            self.s.board.edge_count() - 1
        } else {
            self.s.board.vertex_count() - 1
        };
        if !is_ascii_digits(&raw_id) {
            let short = match kind {
                "settle" => "v",
                "town" => "tn",
                _ => "tr",
            };
            return Err(IllegalAction::new(format!(
                "'{raw_id}' isn't a {} id - type '{short}' alone to see them marked",
                spot.name()
            ))
            .into());
        }
        let id = raw_id.parse::<usize>().unwrap_or(usize::MAX);
        if id > last {
            return Err(IllegalAction::new(format!(
                "there is no {} {raw_id} (ids run 0-{last})",
                spot.name()
            ))
            .into());
        }
        let action = match kind {
            "settle" => Action::Settle(id),
            "town" => Action::Town(id),
            _ => Action::Trail(id),
        };
        Ok(Some(action))
    }

    fn parse_main(
        &self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        cmd: &str,
        args: &[&str],
    ) -> Result<Option<MainCmd>, MainErr> {
        let s = &self.s;
        let p = self.human;
        match cmd {
            "r" | "roll" => Ok(Some(MainCmd::Action(Action::Roll))),
            "e" | "end" | "done" | "pass" => Ok(Some(MainCmd::Action(Action::End))),
            "v" | "village" => {
                let legal = s.legal_villages(p, false);
                Ok(self
                    .build(
                        w,
                        read_line,
                        "settle",
                        "village",
                        &legal,
                        args,
                        "no legal village spots (need a trail leading to an open spot)",
                    )?
                    .map(MainCmd::Action))
            }
            "tn" | "town" => {
                let legal = s.legal_towns(p);
                Ok(self
                    .build(
                        w,
                        read_line,
                        "town",
                        "town",
                        &legal,
                        args,
                        "no villages to upgrade",
                    )?
                    .map(MainCmd::Action))
            }
            "tr" | "trail" => {
                let legal = s.legal_trails(p);
                Ok(self
                    .build(
                        w,
                        read_line,
                        "trail",
                        "trail",
                        &legal,
                        args,
                        "nowhere to build a trail",
                    )?
                    .map(MainCmd::Action))
            }
            "vn" | "venture" => Ok(Some(MainCmd::Action(Action::BuyVenture))),
            "rg" | "ranger" => Ok(Some(MainCmd::Action(Action::PlayRanger))),
            "pf" | "pathfinder" => Ok(Some(MainCmd::Action(Action::PlayPathfinder))),
            "play" if !args.is_empty() => {
                self.parse_main(w, read_line, &args[0].to_ascii_lowercase(), &args[1..])
            }
            "hoard" => {
                let r = args.first().and_then(|a| parse_res(a));
                match r {
                    Some(res) => Ok(Some(MainCmd::Action(Action::PlayHoard(res)))),
                    None => Err(IllegalAction::new("usage: hoard <resource>").into()),
                }
            }
            "windfall" => {
                let mut rs: Vec<Option<usize>> =
                    args.iter().take(2).map(|x| parse_res(x)).collect();
                if rs.len() == 1 && rs[0].is_some() {
                    rs.push(rs[0]);
                }
                if rs.len() != 2 || rs.iter().any(Option::is_none) {
                    return Err(IllegalAction::new("usage: windfall <res> <res>").into());
                }
                let (r0, r1) = (rs[0].unwrap(), rs[1].unwrap());
                Ok(Some(MainCmd::Action(Action::PlayWindfall(
                    r0.min(r1),
                    r0.max(r1),
                ))))
            }
            "t" | "trade" | "bank" => {
                let words: Vec<&str> = args
                    .iter()
                    .copied()
                    .filter(|x| !is_ascii_digits(x))
                    .collect();
                if words.len() < 2 {
                    return Err(IllegalAction::new(
                        "usage: t <give> <get> [n]   e.g. t timber stone  (n = number of trades)",
                    )
                    .into());
                }
                let (Some(give), Some(get)) =
                    (parse_res(words[0]), parse_res(words[words.len() - 1]))
                else {
                    return Err(IllegalAction::new("unknown resource").into());
                };
                let a = Action::Bank { give, get };
                let n = match args.last().copied().filter(|x| is_ascii_digits(x)) {
                    None => 1,
                    Some(x) => x.parse::<usize>().map_err(|_| {
                        IllegalAction::new("n is the number of trades, e.g. t timber stone 2")
                    })?,
                };
                if n == 1 {
                    return Ok(Some(MainCmd::Action(a)));
                }
                if n < 1 {
                    return Err(IllegalAction::new(
                        "n is the number of trades, e.g. t timber stone 2",
                    )
                    .into());
                }
                let ratio = s.trade_ratio(p, give) as usize;
                let need = ratio.saturating_mul(n);
                if s.phase == Phase::Main && give != get && (s.hands[p][give] as usize) < need {
                    return Err(IllegalAction::new(format!(
                        "{n} trades need {need} {} at {ratio}:1 - you have {}",
                        RES_NAMES[give], s.hands[p][give]
                    ))
                    .into());
                }
                if s.phase == Phase::Main && (s.bank[get] as usize) < n {
                    return Err(IllegalAction::new(format!(
                        "the bank has only {} {}",
                        s.bank[get], RES_NAMES[get]
                    ))
                    .into());
                }
                Ok(Some(MainCmd::Repeat(n, a)))
            }
            "offer" => {
                let joined = format!(" {} ", args.join(" ").to_ascii_lowercase());
                let Some((left, right)) = joined.split_once(" for ") else {
                    return Err(IllegalAction::new(
                        "usage: offer <cards> for <cards>   e.g. offer 2 timber for stone",
                    )
                    .into());
                };
                let give = parse_cards(left.split_whitespace());
                let get = parse_cards(right.split_whitespace());
                let (Some(give), Some(get)) = (give, get) else {
                    return Err(IllegalAction::new("couldn't parse the offer").into());
                };
                if !give.iter().any(|&c| c > 0) || !get.iter().any(|&c| c > 0) {
                    return Err(IllegalAction::new("couldn't parse the offer").into());
                }
                if s.phase != Phase::Main {
                    return Err(IllegalAction::new("roll first").into());
                }
                if (0..5).any(|r| give[r] > s.hands[p][r]) {
                    return Err(IllegalAction::new("you don't have those cards").into());
                }
                Ok(Some(MainCmd::Offer { give, get }))
            }
            _ => Err(IllegalAction::new(format!("unknown command '{cmd}' (type help)")).into()),
        }
    }

    fn human_offer(
        &mut self,
        w: &mut dyn Write,
        read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
        give: [i32; 5],
        get: [i32; 5],
    ) -> Result<(), Control> {
        let st = self.style();
        let mut accepters: Vec<usize> = Vec::new();
        let mut terms: HashMap<usize, ([i32; 5], [i32; 5])> = HashMap::new();
        for q in 0..self.s.n {
            if q == self.human {
                continue;
            }
            let (ok, _gain) = self.agents[q]
                .as_mut()
                .expect("bot seat")
                .evaluate_offer(&self.s, q, self.human, give, get);
            let mut line = if ok {
                st.fg_bold("accepts", 46)
            } else {
                st.fg("declines", 203)
            };
            if ok {
                accepters.push(q);
                terms.insert(q, (give, get));
            } else if let Some(c) = self.agents[q]
                .as_mut()
                .expect("bot seat")
                .counter_offer(&self.s, q, self.human, give, get)
                && self.s.can_afford(self.human, &c.give)
            {
                accepters.push(q);
                terms.insert(q, (c.give, c.get));
                line.push_str(&st.fg(
                    &format!(
                        ", but would give {} for {}",
                        fmt_cards(&c.get),
                        fmt_cards(&c.give)
                    ),
                    220,
                ));
            }
            let pname = self.renderer().pname(q, None);
            Self::out(w, &format!("     {pname}: {line}"));
        }

        let mut chosen = if accepters.len() == 1 && terms[&accepters[0]] == (give, get) {
            Some(accepters[0])
        } else {
            None
        };
        if !accepters.is_empty() && chosen.is_none() {
            let names = accepters
                .iter()
                .map(|&q| self.s.names[q].as_str())
                .collect::<Vec<_>>()
                .join("/");
            let prompt = format!("trade with whom? {names} (blank = nobody)");
            while chosen.is_none() {
                let ans = self.ask(&prompt, read_line)?;
                if ans.is_empty() {
                    break;
                }
                chosen = self.match_player(&ans, &accepters);
            }
        }
        let Some(partner) = chosen else {
            // Nothing happened: drop this decision's undo point.
            if let Some(snap) = self.history.pop() {
                self.rec.truncate(snap.rec_len);
            }
            return Ok(());
        };
        let (final_give, final_get) = terms[&partner];
        if let Err(ex) = self.act(
            &Action::Trade {
                partner,
                give: final_give,
                get: final_get,
            },
            1,
        ) {
            if let Some(snap) = self.history.pop() {
                self.rec.truncate(snap.rec_len);
            }
            self.warn(w, &ex.to_string());
        }
        Ok(())
    }

    // ------------------------------------------------------------- game over

    pub fn game_over(&self, w: &mut dyn Write) {
        let s = &self.s;
        let st = self.style();
        let r = self.renderer();
        self.show(w, None, None, None);
        Self::out(w, "");
        if s.winner == Some(self.human) {
            Self::out(w, &st.fg_bold("  ♛ ♛ ♛  YOU WIN!  ♛ ♛ ♛", 226));
        } else if let Some(win) = s.winner {
            Self::out(
                w,
                &st.fg_bold(&format!("  {} wins.", s.names[win]), PLAYER_COLORS[win]),
            );
        }
        Self::out(w, "");
        Self::out(w, &st.bold("  Final scores"));
        let mut order: Vec<usize> = (0..s.n).collect();
        order.sort_by_key(|&q| std::cmp::Reverse(s.fame(q)));
        for p in order {
            let mut parts = vec![
                plural(s.villages[p].len(), "village", None),
                plural(s.towns[p].len(), "town", Some("towns")),
            ];
            if s.longest == Some(p) {
                parts.push("great trail".to_string());
            }
            if s.patrol == Some(p) {
                parts.push("great patrol".to_string());
            }
            if s.landmarks(p) > 0 {
                parts.push(plural(s.landmarks(p) as usize, "landmark", None));
            }
            Self::out(
                w,
                &format!(
                    "   {} {:>2} fame  ({})",
                    r.pname(p, Some(9)),
                    s.fame(p),
                    parts.join(", ")
                ),
            );
        }
        if !self.reviews.is_empty() {
            Self::out(w, "");
            Self::out(w, &st.bold("  Your decision review"));
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for rv in &self.reviews {
                *counts.entry(rv.verdict.as_str()).or_insert(0) += 1;
            }
            let summary: String = VERDICTS
                .iter()
                .map(|(_, v)| {
                    let n = counts.get(v.name).copied().unwrap_or(0);
                    st.fg_bold(&format!("{} {n}   ", v.name), v.color)
                })
                .collect();
            Self::out(w, &format!("   {summary}"));
            let loss: f64 = self.reviews.iter().map(|rv| rv.delta).sum();
            let good = self.reviews.iter().filter(|rv| rv.delta < 0.2).count();
            let acc = 100.0 * good as f64 / self.reviews.len() as f64;
            Self::out(
                w,
                &format!(
                    "   accuracy {acc:.0}% of {} decisions  ·  total value lost {loss:.2} fame-eq",
                    self.reviews.len()
                ),
            );
            let mut worst: Vec<&ReviewRow> =
                self.reviews.iter().filter(|rv| rv.delta >= 0.2).collect();
            worst.sort_by(|a, b| b.delta.total_cmp(&a.delta));
            worst.truncate(5);
            if !worst.is_empty() {
                Self::out(w, &st.bold("   Biggest misses:"));
                for rv in worst {
                    let ph = rv.phase.replace('_', " ");
                    Self::out(
                        w,
                        &format!("    turn {:>3} {ph:<16} you: {}", rv.turn, rv.label),
                    );
                    let detail = format!("             −{:.2}  engine: {}", rv.delta, rv.best);
                    Self::out(w, &st.dim(&clip(&detail, term_width().saturating_sub(1))));
                }
            }
        }
        Self::out(w, "");
        Self::out(
            w,
            &format!("  This board again (with new dice): {}", self.replay_cmd()),
        );
    }

    /// Format the interactive prompt string for tests or custom frontends.
    pub fn prompt_prefix(&self, prompt: &str) -> String {
        self.format_prompt(prompt)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_review(
    color: bool,
    human: usize,
    turn: usize,
    phase: Phase,
    at: usize,
    mine: f64,
    best: f64,
    best_desc: &str,
    label: &str,
    cmd: Option<&str>,
) -> (String, ReviewRow, Value) {
    let delta = (best - mine).max(0.0);
    let v = verdict(delta);
    let st = Style::new(color);
    let head = format!("  ◆ {} {}", v.symbol, v.name);
    let mut msg = st.fg_bold(&head, v.color);
    if delta >= 0.05 {
        let cost = format!("  (−{delta:.2} fame-eq)");
        let lead = match cmd {
            Some(c) => format!("  engine: → {c}  "),
            None => "  engine: ".to_string(),
        };
        let room = term_width()
            .saturating_sub(1 + head.chars().count() + cost.chars().count() + lead.chars().count());
        msg.push_str(&st.fg(&cost, v.color));
        msg.push_str(&st.fg("  engine: ", 250));
        if let Some(c) = cmd {
            msg.push_str(&st.fg_bold(&format!("→ {c}"), 117));
            msg.push_str("  ");
        }
        msg.push_str(&st.fg(&clip(best_desc, room), 250));
    }
    let stored_best = match cmd {
        Some(c) => format!("→ {c}  {best_desc}"),
        None => best_desc.to_string(),
    };
    let row = ReviewRow {
        turn,
        phase: phase.as_str().to_string(),
        label: label.to_string(),
        best: stored_best.clone(),
        delta,
        verdict: v.name.to_string(),
    };
    let kind = if label.contains("offer") {
        "offer"
    } else {
        phase.as_str()
    };
    let val = json!({
        "token": at,
        "at": at,
        "seat": human,
        "turn": turn,
        "phase": phase.as_str(),
        "kind": kind,
        "label": label,
        "best": stored_best,
        "delta": round3(delta),
        "verdict": v.name,
        "forced": false,
    });
    (msg, row, val)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn ask_trade_impl(
    s: &mut GameState,
    agents: &mut [Option<AIPlayer>],
    coach: &mut AIPlayer,
    human: usize,
    color: bool,
    review_on: bool,
    review_at: usize,
    w: &mut dyn Write,
    read_line: &mut dyn FnMut(&str, &GameState) -> Option<String>,
    q: usize,
    proposer: usize,
    give: [i32; 5],
    get: [i32; 5],
) -> Result<
    (
        HumanReply,
        Option<Action>,
        Option<(String, ReviewRow, Value)>,
    ),
    Control,
> {
    let st = Style::new(color);
    let hand = s.hands[q];
    let mut after = [0i32; 5];
    for r in 0..5 {
        after[r] = hand[r] + give[r] - get[r];
    }
    {
        let r = Renderer::new(s, human, color);
        Game::out(
            w,
            &format!(
                "  You have {}  →  after {}",
                r.hand_chips(&hand),
                r.hand_chips(&after)
            ),
        );
        Game::out(
            w,
            &st.fg(
                &format!("  this trade {}", r.hand_change(&hand, &after, q)),
                110,
            ),
        );
    }
    let prompt = format!(
        "{} gives you {} for your {}. accept? [y/N, hint, or counter: c <you give> for <you get>]",
        s.names[proposer],
        fmt_cards(&give),
        fmt_cards(&get)
    );
    loop {
        let Some(raw) = read_line(&prompt, s) else {
            return Err(Control::Quit);
        };
        let ans = raw.trim().to_ascii_lowercase();
        if ans == "undo" {
            return Err(Control::Undo);
        }
        let words: Vec<&str> = ans.split_whitespace().collect();
        if matches!(words.first().copied(), Some("c" | "counter")) {
            if let Some(trade_act) =
                counter_impl(s, agents, color, w, q, proposer, &words[1..], give, get)
            {
                return Ok((HumanReply::Traded, Some(trade_act), None));
            }
            continue;
        }
        if matches!(ans.as_str(), "h" | "hint") {
            let (ok, gain) = coach.evaluate_offer(s, q, proposer, give, get);
            Game::out(
                w,
                &st.fg(
                    &format!(
                        "  engine: {} (net value for you {gain:+.2}, includes what {} builds with it)",
                        if ok { "ACCEPT" } else { "DECLINE" },
                        s.names[proposer]
                    ),
                    110,
                ),
            );
            continue;
        }
        if matches!(ans.as_str(), "y" | "yes" | "n" | "no" | "") {
            let yes = matches!(ans.as_str(), "y" | "yes");
            let rev = if review_on {
                let (_ok, gain) = coach.evaluate_offer(s, q, proposer, give, get);
                let mine = if yes { gain } else { 0.0 };
                let best = gain.max(0.0);
                let eng = if gain > 0.0 { "accept" } else { "decline" };
                let desc = format!("{eng} (trade worth {gain:+.2} to you)");
                let label = format!(
                    "{} {}'s offer",
                    if yes { "accept" } else { "decline" },
                    s.names[proposer]
                );
                Some(build_review(
                    color, human, s.turn, s.phase, review_at, mine, best, &desc, &label, None,
                ))
            } else {
                None
            };
            let reply = if yes {
                HumanReply::Accept
            } else {
                HumanReply::Decline
            };
            return Ok((reply, None, rev));
        }
        Game::out(w, &st.fg("  ✗ answer y or n", 203));
    }
}

#[allow(clippy::too_many_arguments)]
fn counter_impl(
    s: &mut GameState,
    agents: &mut [Option<AIPlayer>],
    color: bool,
    w: &mut dyn Write,
    q: usize,
    proposer: usize,
    words: &[&str],
    give: [i32; 5],
    get: [i32; 5],
) -> Option<Action> {
    let st = Style::new(color);
    let joined = format!(" {} ", words.join(" "));
    let Some((left, right)) = joined.split_once(" for ") else {
        Game::out(
            w,
            &st.fg(
                "  ✗ usage: c <cards you give> for <cards you get>   e.g. c timber for stone",
                203,
            ),
        );
        return None;
    };
    let mine = parse_cards(left.split_whitespace());
    let theirs = parse_cards(right.split_whitespace());
    let (Some(mine), Some(theirs)) = (mine, theirs) else {
        Game::out(
            w,
            &st.fg(
                "  ✗ usage: c <cards you give> for <cards you get>   e.g. c timber for stone",
                203,
            ),
        );
        return None;
    };
    if !mine.iter().any(|&c| c > 0) || !theirs.iter().any(|&c| c > 0) {
        Game::out(
            w,
            &st.fg(
                "  ✗ usage: c <cards you give> for <cards you get>   e.g. c timber for stone",
                203,
            ),
        );
        return None;
    }
    if !s.can_afford(q, &mine) {
        Game::out(w, &st.fg("  ✗ you don't have those cards", 203));
        return None;
    }
    if theirs == give && mine == get {
        Game::out(
            w,
            &st.fg("  ✗ that is the offer you were made - answer y", 203),
        );
        return None;
    }
    let ok = s.can_afford(proposer, &theirs)
        && agents[proposer]
            .as_mut()
            .is_some_and(|bot| bot.accepts_counter(s, proposer, theirs, mine).0);
    if !ok {
        Game::out(
            w,
            &st.fg(
                &format!("  {} turns your counter-offer down", s.names[proposer]),
                110,
            ),
        );
        return None;
    }
    Game::out(w, &st.fg(&format!("  {} accepts", s.names[proposer]), 110));
    let action = Action::Trade {
        partner: q,
        give: theirs,
        get: mine,
    };
    if s.apply(&action).is_ok() {
        Some(action)
    } else {
        None
    }
}

struct RefCellWriter<'cell, 'w, W: Write + ?Sized>(&'cell std::cell::RefCell<&'w mut W>);

impl<W: Write + ?Sized> Write for RefCellWriter<'_, '_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.borrow_mut().flush()
    }
}

// =========================================================== non-interactive

/// Resolve a saved game id (`"last"` picks the newest game, optionally filtering unfinished).
pub fn pick_game(home_dir: &Path, which: &str, unfinished: bool) -> Option<String> {
    if which != "last" {
        return Some(which.to_string());
    }
    let games = store::list_games_in(home_dir, 50, "").ok()?;
    games
        .into_iter()
        .find(|g| !(unfinished && g.finished))
        .map(|g| g.id)
}

fn format_local_time(ts: f64) -> String {
    let secs = ts.floor() as i64;
    let dt = DateTime::from_timestamp(secs, 0)
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).expect("unix epoch"));
    dt.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// Print the saved games list (`--games`).
pub fn list_games<W: Write>(home_dir: &Path, w: &mut W) {
    let games = store::list_games_in(home_dir, 50, "").unwrap_or_default();
    let old = store::other_versions_in(home_dir, "").unwrap_or(0);
    if old > 0 {
        let gdir = store::games_dir_in(home_dir, "")
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| home_dir.join("games").display().to_string());
        let s_pl = if old == 1 { "" } else { "s" };
        let verb = if old == 1 { "was" } else { "were" };
        let _ = writeln!(
            w,
            "  {old} saved game{s_pl} in {gdir} {verb} written by another version of Hexfield and can't be opened by this one."
        );
    }
    if games.is_empty() {
        let _ = writeln!(w, "  No saved games yet.");
        return;
    }
    let _ = writeln!(w, "  {:<22} {:<17} {:<34} state", "id", "when", "players");
    for g in games {
        let when = format_local_time(g.updated.unwrap_or(0.0));
        let who = g
            .players
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let state = match g.result.as_ref().and_then(Value::as_object) {
            Some(res) => {
                let winner = res
                    .get("winner")
                    .and_then(Value::as_u64)
                    .and_then(|idx| g.players.get(idx as usize))
                    .map_or("?", |p| p.name.as_str());
                let rounds = res.get("rounds").and_then(Value::as_u64).unwrap_or(0);
                format!("{winner} won in {rounds} rounds")
            }
            None => format!("round {} - resume with --resume {}", g.round, g.id),
        };
        let _ = writeln!(
            w,
            "  {:<22} {:<17} {:<34} {state}",
            g.id,
            when,
            clip(&who, 33)
        );
    }
    let _ = writeln!(
        w,
        "\n  --replay ID steps through a game; --resume ID plays on."
    );
}

/// Print aggregate coach statistics across finished games (`--stats`).
pub fn show_stats<W: Write>(home_dir: &Path, w: &mut W) {
    let st = match store::stats_in(home_dir, 200, "") {
        Ok(s) => s,
        Err(ex) => {
            let _ = writeln!(w, "  Can't read stats: {ex}");
            return;
        }
    };
    let games = &st.games;
    if games.is_empty() {
        let _ = writeln!(
            w,
            "  No finished games yet: statistics appear after your first one."
        );
        return;
    }
    let rated: Vec<_> = games.iter().filter(|g| g.accuracy.is_some()).collect();
    let _ = writeln!(
        w,
        "  {} finished games, {} won ({:.0}%).",
        games.len(),
        st.won,
        100.0 * st.won as f64 / games.len() as f64
    );
    if !rated.is_empty() {
        let avg_acc: f64 =
            rated.iter().map(|g| g.accuracy.unwrap_or(0.0)).sum::<f64>() / rated.len() as f64;
        let avg_lost: f64 =
            rated.iter().map(|g| g.lost.unwrap_or(0.0)).sum::<f64>() / rated.len() as f64;
        let _ = writeln!(
            w,
            "  Accuracy {avg_acc:.0}% on average, {avg_lost:.2} fame-eq lost per game."
        );
        let _ = writeln!(w, "\n  Last games (oldest first): accuracy %");
        let start = rated.len().saturating_sub(20);
        let tail = rated[start..]
            .iter()
            .map(|g| {
                format!(
                    "{:.0}{}",
                    g.accuracy.unwrap_or(0.0),
                    if g.won { "*" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join("  ");
        let _ = writeln!(w, "   {tail}    (* = won)");
    }
    if !st.groups.is_empty() {
        let _ = writeln!(
            w,
            "\n  Where the points go            decisions  accuracy  lost per decision"
        );
        let mut groups: Vec<_> = st.groups.iter().collect();
        groups.sort_by(|(ka, a), (kb, b)| b.lost.total_cmp(&a.lost).then_with(|| ka.cmp(kb)));
        for (k, t) in groups {
            let _ = writeln!(
                w,
                "   {k:<28} {:>8}  {:>7.0}%  {:>10.3}",
                t.n,
                t.accuracy.unwrap_or(0.0),
                t.per
            );
        }
    }
}

/// Interactive step-by-step replay of a saved game (`--replay ID`).
pub fn replay_game<R: BufRead, W: Write>(
    args: &CliArgs,
    home_dir: &Path,
    reader: &mut R,
    w: &mut W,
) {
    let which = args.replay.as_deref().unwrap_or("last");
    let Some(gid) = pick_game(home_dir, which, false) else {
        let _ = writeln!(w, "  Can't open that game: bad game id");
        return;
    };
    let (rec, _) = match store::load_in(home_dir, &gid, "") {
        Ok(loaded) => loaded,
        Err(ex) => {
            let _ = writeln!(w, "  Can't open that game: {ex}");
            return;
        }
    };
    let seat = rec.humans().first().copied().unwrap_or(0);
    let steps = rec.steps();
    let reviews: HashMap<usize, &Value> = rec
        .reviews
        .iter()
        .filter_map(|r| {
            r.get("at")
                .and_then(Value::as_u64)
                .map(|at| (at as usize, r))
        })
        .collect();
    let color = use_color_default() && !args.no_color;
    let mut k = 0usize;
    let _ = writeln!(
        w,
        "  Replay of {gid}: {} moves. Enter = next move, b = back, a number = jump to that move, t = next turn, q = quit.",
        steps.len()
    );
    loop {
        let upto = if k > 0 { steps[k - 1] + 1 } else { 0 };
        let s = match rec.replay(Some(upto)) {
            Ok(state) => state,
            Err(ex) => {
                let _ = writeln!(w, "  Replay error: {ex}");
                return;
            }
        };
        let r = Renderer::new(&s, seat, color);
        let _ = writeln!(w);
        let _ = writeln!(w, "{}", r.screen(None, None, None));
        let _ = writeln!(w, "  move {k}/{}", steps.len());
        let nxt = if k < steps.len() {
            steps[k]
        } else {
            rec.entries.len()
        };
        for (i, entry) in rec.entries.iter().enumerate().take(nxt).skip(upto) {
            if matches!(entry, Entry::Mark { .. })
                && let Some(rv) = reviews.get(&i)
            {
                let label = rv.get("label").and_then(Value::as_str).unwrap_or("");
                let verdict_str = rv.get("verdict").and_then(Value::as_str).unwrap_or("");
                let delta = rv.get("delta").and_then(Value::as_f64).unwrap_or(0.0);
                let best = rv.get("best").and_then(Value::as_str).unwrap_or("");
                let extra = if delta >= 0.05 {
                    format!(" (-{delta:.2} fame-eq; engine: {best})")
                } else {
                    String::new()
                };
                let _ = writeln!(w, "  ◆ you played: {label}  -  {verdict_str}{extra}");
            }
        }
        let _ = write!(w, "  replay › ");
        let _ = w.flush();
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => {
                let _ = writeln!(w);
                return;
            }
            Ok(_) => {}
        }
        let cmd = line.trim().to_ascii_lowercase();
        if cmd == "q" || cmd == "quit" {
            return;
        }
        if cmd == "b" {
            k = k.saturating_sub(1);
        } else if is_ascii_digits(&cmd) {
            if let Ok(target) = cmd.parse::<usize>() {
                k = target.min(steps.len());
            }
        } else if cmd == "t" {
            let turn = s.turn;
            while k < steps.len()
                && rec
                    .replay(Some(steps[k] + 1))
                    .is_ok_and(|st| st.turn == turn)
            {
                k += 1;
            }
            k = (k + 1).min(steps.len());
        } else {
            k = (k + 1).min(steps.len());
        }
    }
}

/// Dispatch CLI modes using injectable streams and an optional store directory override.
pub fn run_with_streams<R: BufRead, W: Write>(
    args: &CliArgs,
    home_dir: Option<&Path>,
    reader: &mut R,
    writer: &mut W,
) -> Result<(), String> {
    args.validate()?;
    let home = home_dir.map(Path::to_path_buf).unwrap_or_else(store::home);
    if args.games {
        list_games(&home, writer);
        return Ok(());
    }
    if args.stats {
        show_stats(&home, writer);
        return Ok(());
    }
    if args.replay.is_some() {
        replay_game(args, &home, reader, writer);
        return Ok(());
    }
    if let Some(ref which) = args.resume {
        let Some(gid) = pick_game(&home, which, true) else {
            let _ = writeln!(writer, "  No unfinished saved game to resume.");
            return Ok(());
        };
        let (rec, _) = match store::load_in(&home, &gid, "") {
            Ok(loaded) => loaded,
            Err(ex) => {
                let _ = writeln!(writer, "  Can't open that game: {ex}");
                return Ok(());
            }
        };
        if rec.humans().len() != 1 {
            let _ = writeln!(
                writer,
                "  That game has several human players: open it in the browser (hexfield-web)."
            );
            return Ok(());
        }
        let mut game = Game::new_with_home(args.clone(), Some(rec), Some(gid), home)?;
        game.run_io(reader, writer);
        return Ok(());
    }
    let mut game = Game::new_with_home(args.clone(), None, None, home)?;
    game.run_io(reader, writer);
    Ok(())
}

/// Entry point used by `src/bin/hexfield.rs`.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = CliArgs::parse();
    if let Err(msg) = args.validate() {
        CliArgs::command()
            .error(ErrorKind::ValueValidation, msg)
            .exit();
    }
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    run_with_streams(&args, None, &mut reader, &mut stdout)
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })
}

/// Process-exit entry point for `src/bin/hexfield.rs`.
pub fn main_cli() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("hexfield: {err}");
            ExitCode::FAILURE
        }
    }
}
