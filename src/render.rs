//! ANSI terminal rendering: coloured hex board, player panel, event log, and second-person phrasing.

use crate::constants::{
    COST_TOWN, COST_TRAIL, COST_VENTURE, COST_VILLAGE, DockKind, HOARD, LANDMARK, MAX_TOWNS,
    MAX_TRAILS, MAX_VILLAGES, PATHFINDER, RANGER, VENTURE_NAMES, WINDFALL, pips,
};
use crate::game::{EventPlayer, GameEvent, GameState, Phase};

// 256-colour palette
pub const TERRAIN_BG: [u8; 6] = [28, 130, 107, 178, 245, 180]; // timber clay wool grain stone badlands
pub const TERRAIN_FG: [u8; 6] = [157, 223, 230, 230, 255, 94];
pub const TERRAIN_TXT: [&str; 6] = ["TIMBER", "CLAY", "WOOL", "GRAIN", "STONE", "BADLANDS"];
pub const RES_CHIP_BG: [u8; 5] = [28, 130, 107, 178, 245];
pub const RES_CHIP_FG: [u8; 5] = [231, 231, 231, 16, 16];
pub const OCEAN_BG: u8 = 24;
pub const OCEAN_FG: u8 = 31;
pub const GROUT_BG: u8 = 237;
pub const GROUT_FG: u8 = 243;
pub const PLAYER_COLORS: [u8; 6] = [196, 39, 208, 255, 77, 170];
pub const PLAYER_COLOR_NAMES: [&str; 6] = ["Red", "Blue", "Orange", "White", "Green", "Purple"];
pub const TOKEN_BG: u8 = 230;
pub const DICE: [char; 6] = ['⚀', '⚁', '⚂', '⚃', '⚄', '⚅'];
pub const RES_ABBR: [&str; 5] = ["Ti", "Cl", "Wo", "Gr", "St"];

/// What you can build, in the web's order: `(label, cost, command)`.
pub const BUILDS: [(&str, [i32; 5], &str); 4] = [
    ("trail", COST_TRAIL, "tr"),
    ("village", COST_VILLAGE, "v"),
    ("town", COST_TOWN, "tn"),
    ("venture", COST_VENTURE, "vn"),
];

pub fn event_icon(kind: &str) -> &'static str {
    match kind {
        "build" => "⌂",
        "roll" => "⚄",
        "produce" => "+",
        "bandit" => "☗",
        "steal" => "✋",
        "venture" => "★",
        "trade" => "⇄",
        "award" => "♛",
        "discard" => "−",
        "win" => "♛",
        _ => "·",
    }
}

/// ANSI SGR styler matching Python's `Style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub color: bool,
}

impl Style {
    pub const fn new(color: bool) -> Self {
        Self { color }
    }

    pub fn paint(
        &self,
        text: &str,
        fg: Option<u8>,
        bg: Option<u8>,
        bold: bool,
        dim: bool,
        italic: bool,
    ) -> String {
        if !self.color {
            return text.to_string();
        }
        let mut codes: Vec<String> = Vec::with_capacity(5);
        if bold {
            codes.push("1".to_string());
        }
        if dim {
            codes.push("2".to_string());
        }
        if italic {
            codes.push("3".to_string());
        }
        if let Some(c) = fg {
            codes.push(format!("38;5;{c}"));
        }
        if let Some(c) = bg {
            codes.push(format!("48;5;{c}"));
        }
        if codes.is_empty() {
            return text.to_string();
        }
        format!("\x1b[{}m{text}\x1b[0m", codes.join(";"))
    }

    pub fn bold(&self, text: &str) -> String {
        self.paint(text, None, None, true, false, false)
    }

    pub fn dim(&self, text: &str) -> String {
        self.paint(text, None, None, false, true, false)
    }

    pub fn fg(&self, text: &str, fg: u8) -> String {
        self.paint(text, Some(fg), None, false, false, false)
    }

    pub fn fg_bold(&self, text: &str, fg: u8) -> String {
        self.paint(text, Some(fg), None, true, false, false)
    }

    pub fn fg_italic(&self, text: &str, fg: u8) -> String {
        self.paint(text, Some(fg), None, false, false, true)
    }

    pub fn fg_bg_bold(&self, text: &str, fg: u8, bg: u8) -> String {
        self.paint(text, Some(fg), Some(bg), true, false, false)
    }
}

/// Remove ANSI SGR escape sequences (`\x1b\[[0-9;]*m`).
pub fn strip_ansi(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'm' {
                i = j + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Visible character count (Unicode scalar values after stripping ANSI SGR codes).
pub fn visible_len(s: &str) -> usize {
    strip_ansi(s).chars().count()
}

/// Right-pad `s` with spaces to at least `width` visible characters.
pub fn pad(s: &str, width: usize) -> String {
    let vlen = visible_len(s);
    if vlen >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - vlen))
    }
}

/// Shorten plain text to `width` characters with an ellipsis.
pub fn clip(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Current terminal width in columns, falling back to `140` (matches `shutil.get_terminal_size((140, 50))`).
pub fn term_width() -> usize {
    if let Ok(val) = std::env::var("COLUMNS")
        && let Ok(cols) = val.parse::<usize>()
        && cols > 0
    {
        return cols;
    }
    terminal_columns_from_tty().unwrap_or(140)
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn terminal_columns_from_tty() -> Option<usize> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return None;
    }
    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }
    #[cfg(target_env = "musl")]
    type IoctlReq = std::ffi::c_int;
    #[cfg(not(target_env = "musl"))]
    type IoctlReq = std::ffi::c_ulong;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    const TIOCGWINSZ: IoctlReq = 0x5413;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const TIOCGWINSZ: IoctlReq = 0x4008_7468;

    unsafe extern "C" {
        fn ioctl(fd: std::ffi::c_int, request: IoctlReq, ...) -> std::ffi::c_int;
    }

    let mut ws = Winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: stdout is a valid fd (1) and `ws` is a valid mutable `Winsize` pointer for `TIOCGWINSZ`.
    let rc = unsafe { ioctl(1, TIOCGWINSZ, &mut ws) };
    if rc == 0 && ws.ws_col > 0 {
        Some(ws.ws_col as usize)
    } else {
        None
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
fn terminal_columns_from_tty() -> Option<usize> {
    None
}

pub fn plural(n: usize, word: &str, many: Option<&str>) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else if let Some(m) = many
        && !m.is_empty()
    {
        format!("{n} {m}")
    } else {
        format!("{n} {word}s")
    }
}

/// Bank/dock trades needed before `hand` covers `cost` (`None` if spare cards can't make it).
pub fn trades_short(hand: &[i32; 5], cost: &[i32; 5], ratios: &[i32; 5]) -> Option<i32> {
    let mut miss = 0i32;
    let mut spare = 0i32;
    for r in 0..5 {
        miss += (cost[r] - hand[r]).max(0);
        spare += (hand[r] - cost[r]).max(0) / ratios[r];
    }
    (spare >= miss).then_some(miss)
}

/// True unless `NO_COLOR` is set to a non-empty value.
pub fn use_color_default() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

/// Character-grid canvas with per-cell 256-colour foreground/background and bold flag.
#[derive(Debug, Clone)]
pub struct Canvas {
    w: usize,
    h: usize,
    ch: Vec<Vec<char>>,
    fg: Vec<Vec<Option<u8>>>,
    bg: Vec<Vec<Option<u8>>>,
    bold: Vec<Vec<bool>>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            ch: vec![vec![' '; w]; h],
            fg: vec![vec![None; w]; h],
            bg: vec![vec![None; w]; h],
            bold: vec![vec![false; w]; h],
        }
    }

    pub fn width(&self) -> usize {
        self.w
    }

    pub fn height(&self) -> usize {
        self.h
    }

    pub fn bg_at(&self, x: i32, y: i32) -> Option<u8> {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.bg[y as usize][x as usize]
        } else {
            None
        }
    }

    pub fn put(&mut self, x: i32, y: i32, c: char, fg: Option<u8>, bg: Option<u8>, bold: bool) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let (ux, uy) = (x as usize, y as usize);
            self.ch[uy][ux] = c;
            self.fg[uy][ux] = fg;
            self.bg[uy][ux] = bg;
            self.bold[uy][ux] = bold;
        }
    }

    pub fn text(&mut self, x: i32, y: i32, s: &str, fg: Option<u8>, bg: Option<u8>, bold: bool) {
        for (i, c) in s.chars().enumerate() {
            self.put(x + i as i32, y, c, fg, bg, bold);
        }
    }

    pub fn ctext(&mut self, cx: i32, y: i32, s: &str, fg: Option<u8>, bg: Option<u8>, bold: bool) {
        let half = (s.chars().count() / 2) as i32;
        self.text(cx - half, y, s, fg, bg, bold);
    }

    pub fn lines(&self, color: bool) -> Vec<String> {
        let mut out = Vec::with_capacity(self.h);
        for y in 0..self.h {
            if !color {
                out.push(self.ch[y].iter().collect());
                continue;
            }
            let mut line = String::new();
            let mut cur: Option<(Option<u8>, Option<u8>, bool)> = None;
            for x in 0..self.w {
                let st = (self.fg[y][x], self.bg[y][x], self.bold[y][x]);
                if cur != Some(st) {
                    line.push_str("\x1b[0");
                    if st.2 {
                        line.push_str(";1");
                    }
                    if let Some(fg) = st.0 {
                        line.push_str(&format!(";38;5;{fg}"));
                    }
                    if let Some(bg) = st.1 {
                        line.push_str(&format!(";48;5;{bg}"));
                    }
                    line.push('m');
                    cur = Some(st);
                }
                line.push(self.ch[y][x]);
            }
            line.push_str("\x1b[0m");
            out.push(line);
        }
        out
    }
}

/// Terminal renderer for a [`GameState`]: board, side panel, chips, log, and layout.
#[derive(Debug, Clone, Copy)]
pub struct Renderer<'a> {
    pub state: &'a GameState,
    pub human: usize,
    pub color: bool,
    pub style: Style,
}

impl<'a> Renderer<'a> {
    pub const fn new(state: &'a GameState, human: usize, color: bool) -> Self {
        Self {
            state,
            human,
            color,
            style: Style::new(color),
        }
    }

    // ----------------------------------------------------------------- board

    pub fn board_lines(
        &self,
        vertex_ids: Option<&[usize]>,
        edge_ids: Option<&[usize]>,
        highlight: Option<&[usize]>,
    ) -> Vec<String> {
        let s = self.state;
        let b = &s.board;
        let mut cv = Canvas::new(b.width, b.height);

        // ocean with sparse waves
        for y in 0..b.height {
            for x in 0..b.width {
                let wave = if self.color && (x * 7 + y * 13) % 23 == 0 {
                    '~'
                } else {
                    ' '
                };
                cv.put(
                    x as i32,
                    y as i32,
                    wave,
                    Some(OCEAN_FG),
                    Some(OCEAN_BG),
                    false,
                );
            }
        }

        // tiles
        for (h, &(cx, cy)) in b.hex_xy.iter().enumerate() {
            let r = b.hex_resource[h];
            let bg = TERRAIN_BG[r];
            for dy in -3i32..=3 {
                let span = if dy.abs() == 3 { 2 } else { 5 };
                for dx in -span..=span {
                    cv.put(cx + dx, cy + dy, ' ', None, Some(bg), false);
                }
            }
            let fg = TERRAIN_FG[r];
            cv.ctext(cx, cy - 2, &b.hex_label(h), Some(fg), Some(bg), true);
            cv.ctext(cx, cy - 1, TERRAIN_TXT[r], Some(fg), Some(bg), false);
            let n = b.hex_number[h];
            if n != 0 {
                let red = n == 6 || n == 8;
                cv.text(
                    cx - 1,
                    cy,
                    &format!("{n:^3}"),
                    Some(if red { 160 } else { 16 }),
                    Some(TOKEN_BG),
                    true,
                );
                let pips_str = "•".repeat(pips(n) as usize);
                cv.ctext(
                    cx,
                    cy + 1,
                    &pips_str,
                    Some(if red { 160 } else { fg }),
                    Some(bg),
                    red,
                );
            }
            if h == s.bandit {
                cv.ctext(cx, cy + 2, " BANDIT ", Some(231), Some(16), true);
            }
            if highlight.is_some_and(|hs| hs.contains(&h)) {
                cv.ctext(cx, cy - 3, "▼▼▼", Some(226), Some(bg), true);
            }
        }

        // edges
        for (e, &(a, c)) in b.edge_vertices.iter().enumerate() {
            let (x1, y1) = b.vertex_xy[a];
            let (x2, y2) = b.vertex_xy[c];
            let owner = s.e_owner[e];
            for (x, y, ch) in edge_cells(x1, y1, x2, y2) {
                match owner {
                    None => cv.put(x, y, ch, Some(GROUT_FG), Some(GROUT_BG), false),
                    Some(o) if self.color => cv.put(
                        x,
                        y,
                        if ch == '│' { '┃' } else { ch },
                        Some(16),
                        Some(PLAYER_COLORS[o]),
                        true,
                    ),
                    Some(o) => {
                        let digit = char::from_digit((o + 1) as u32, 10).unwrap_or('?');
                        cv.put(x, y, digit, Some(16), Some(PLAYER_COLORS[o]), true);
                    }
                }
            }
        }

        // docks
        let (cxm, cym) = b.center;
        for &(e, kind) in &b.docks {
            let (a, c) = b.edge_vertices[e];
            let (x1, y1) = b.vertex_xy[a];
            let (x2, y2) = b.vertex_xy[c];
            let mx = (x1 + x2) as f64 / 2.0;
            let my = (y1 + y2) as f64 / 2.0;
            let dx = mx - cxm;
            let dy = (my - cym) * 2.0;
            let hyp = dx.hypot(dy);
            let d = if hyp == 0.0 { 1.0 } else { hyp };
            let ux = dx / d;
            let uy = dy / d;
            let (label, fg, bg) = match kind {
                DockKind::Any => (" 3:1 ".to_string(), 231, 17),
                DockKind::Resource(r) => (
                    format!(" {} 2:1 ", RES_ABBR[r].to_ascii_uppercase()),
                    RES_CHIP_FG[r],
                    RES_CHIP_BG[r],
                ),
            };
            let lx = (mx + ux * 7.0).round_ties_even() as i32;
            let ly = (my + uy * 2.6).round_ties_even() as i32;
            cv.ctext(lx, ly, &label, Some(fg), Some(bg), true);
            // little dock marks next to the two dock corners
            for (vx, vy) in [(x1, y1), (x2, y2)] {
                let px = (vx as f64 + ux * 2.0).round_ties_even() as i32;
                let py = (vy as f64 + uy * 1.0).round_ties_even() as i32;
                if cv.bg_at(px, py) == Some(OCEAN_BG) {
                    cv.put(px, py, '◦', Some(231), Some(OCEAN_BG), true);
                }
            }
        }

        // vertices / buildings
        for (v, &(x, y)) in b.vertex_xy.iter().enumerate() {
            match s.v_owner[v] {
                None => cv.put(x, y, '·', Some(GROUT_FG), Some(GROUT_BG), false),
                Some(o) => {
                    let pc = PLAYER_COLORS[o];
                    let mark = if self.color {
                        if s.v_level[v] == 1 {
                            " ▲ ".to_string()
                        } else {
                            "▲█▲".to_string()
                        }
                    } else if s.v_level[v] == 1 {
                        format!("[{}]", o + 1)
                    } else {
                        format!("<{}>", o + 1)
                    };
                    cv.text(x - 1, y, &mark, Some(16), Some(pc), true);
                }
            }
        }

        // selection overlays
        if let Some(eids) = edge_ids {
            for &e in eids {
                if e < b.edge_vertices.len() {
                    let (x, y) = self.edge_label_xy(e);
                    cv.text(x - 1, y, &format!("{e:^3}"), Some(16), Some(226), true);
                }
            }
        }
        if let Some(vids) = vertex_ids {
            for &v in vids {
                if v < b.vertex_xy.len() {
                    let (x, y) = b.vertex_xy[v];
                    cv.text(x - 1, y, &format!("{v:^3}"), Some(16), Some(51), true);
                }
            }
        }

        cv.lines(self.color)
    }

    fn edge_label_xy(&self, e: usize) -> (i32, i32) {
        let (a, c) = self.state.board.edge_vertices[e];
        let (x1, y1) = self.state.board.vertex_xy[a];
        let (x2, y2) = self.state.board.vertex_xy[c];
        ((x1 + x2) / 2, (y1 + y2) / 2)
    }

    // ------------------------------------------------------------------ panel

    pub fn chip(&self, r: usize, n: i32) -> String {
        if !self.color {
            return format!("{}:{n}", RES_ABBR[r]);
        }
        let txt = format!(" {} {n} ", RES_ABBR[r]);
        if n == 0 {
            self.style
                .paint(&txt, Some(240), Some(235), false, false, false)
        } else {
            self.style.fg_bg_bold(&txt, RES_CHIP_FG[r], RES_CHIP_BG[r])
        }
    }

    pub fn pname(&self, p: usize, width: Option<usize>) -> String {
        let name = match width {
            Some(w) if w > 0 => {
                let truncated: String = self.state.names[p].chars().take(w).collect();
                let len = truncated.chars().count();
                if len < w {
                    format!("{truncated}{}", " ".repeat(w - len))
                } else {
                    truncated
                }
            }
            _ => self.state.names[p].clone(),
        };
        self.style.fg_bold(&name, PLAYER_COLORS[p])
    }

    pub fn swatch(&self, p: usize) -> String {
        if self.color {
            self.style.fg("██", PLAYER_COLORS[p])
        } else {
            format!("P{} ", p + 1)
        }
    }

    pub fn dice(&self) -> String {
        match self.state.last_roll {
            None => self.style.dim("no roll yet"),
            Some((Some(d1), Some(d2), t)) => {
                let col = if t == 7 { 160 } else { 231 };
                let faces = format!("{} {}", DICE[(d1 - 1) as usize], DICE[(d2 - 1) as usize]);
                format!(
                    "{}  = {}",
                    self.style.fg_bold(&faces, 231),
                    self.style.fg_bold(&format!("{t:>2}"), col)
                )
            }
            Some((_, _, t)) => format!("{t}"),
        }
    }

    pub fn panel_lines(&self, width: usize, log_lines: usize) -> Vec<String> {
        let s = self.state;
        let st = self.style;
        let inner = width.saturating_sub(2);
        let mut lines = Vec::new();
        let cur = if s.phase != Phase::Over {
            s.actor()
        } else {
            s.current
        };
        let phase_str = s.phase.as_str().replace('_', " ");
        let title = format!(" Turn {} · {} · {phase_str} ", s.turn, s.names[cur]);
        lines.push(st.fg(&format!("╭{}╮", "─".repeat(inner)), 240));
        lines.push(format!(
            "{}{}{}",
            st.fg("│", 240),
            pad(&st.bold(&title), inner),
            st.fg("│", 240)
        ));
        lines.push(format!(
            "{}{}{}",
            st.fg("│", 240),
            pad(&format!(" Dice {}", self.dice()), inner),
            st.fg("│", 240)
        ));
        lines.push(st.fg(&format!("╰{}╯", "─".repeat(inner)), 240));

        let hdr = format!(
            "   {:<9}{:>4} {:>5} {:>3} {:>3} {:>5}  awards",
            "player", "fame", "cards", "vn", "rg", "trail"
        );
        lines.push(st.dim(&hdr));

        for p in 0..s.n {
            let fame = s.public_fame(p) + if p == self.human { s.landmarks(p) } else { 0 };
            let mut awards = Vec::new();
            if s.longest == Some(p) {
                awards.push(st.fg_bold("GREAT TRAIL", 226));
            }
            if s.patrol == Some(p) {
                awards.push(st.fg_bold("GREAT PATROL", 213));
            }
            if s.harbormaster == Some(p) {
                awards.push(st.fg_bold("HARBORMASTER", 81));
            }
            let marker = if p == cur {
                st.fg_bold("▶", 226)
            } else {
                " ".to_string()
            };
            let row = format!(
                "{marker} {}{}{} {:>5} {:>3} {:>3} {:>5}  {}",
                self.swatch(p),
                self.pname(p, Some(8)),
                st.bold(&format!("{fame:>4}")),
                s.hand_size(p),
                s.venture_count(p),
                s.rangers[p],
                s.trail_len[p],
                awards.join(" ")
            );
            lines.push(row);
            if p == self.human {
                lines.push(format!("      {}", self.hand_chips(&s.hands[p])));
            }
        }

        lines.push(String::new());

        // human detail
        let h = self.human;
        let dv = &s.ventures[h];
        let nd = &s.new_ventures[h];
        let mut cards = Vec::new();
        for c in [RANGER, PATHFINDER, HOARD, WINDFALL, LANDMARK] {
            if dv[c] + nd[c] > 0 {
                let mut tag = format!("{} x{}", VENTURE_NAMES[c], dv[c] + nd[c]);
                if nd[c] > 0 {
                    tag.push_str(&st.dim(&format!(" ({} new)", nd[c])));
                }
                cards.push(tag);
            }
        }
        let ventures_txt = if cards.is_empty() {
            st.dim("none")
        } else {
            cards.join(", ")
        };
        lines.push(format!("{}{ventures_txt}", st.bold(" Your ventures: ")));

        let hidden_fame = s.landmarks(h);
        let hidden_suffix = if hidden_fame > 0 {
            st.fg(&format!("  (+{hidden_fame} hidden fame)"), 213)
        } else {
            String::new()
        };
        lines.push(format!(
            " Pieces left: {} village, {} town, {} trail{hidden_suffix}",
            MAX_VILLAGES.saturating_sub(s.villages[h].len()),
            MAX_TOWNS.saturating_sub(s.towns[h].len()),
            MAX_TRAILS.saturating_sub(s.trails[h].len()),
        ));

        let rat = s.ratios(h);
        let rat_str: Vec<String> = (0..5)
            .map(|r| format!("{} {}:1", RES_ABBR[r], rat[r]))
            .collect();
        lines.push(format!(" Trade ratios: {}", rat_str.join(" ")));

        let bank: Vec<String> = (0..5)
            .map(|r| format!("{}{}", RES_ABBR[r], s.bank[r]))
            .collect();
        lines.push(st.dim(&format!(
            " Bank {}  ·  venture deck {}",
            bank.join(" "),
            s.deck_size()
        )));
        lines.push(st.fg(&format!(" {}", "─".repeat(inner)), 240));
        lines.extend(self.recent_log(log_lines));
        lines
    }

    pub fn recent_log(&self, k: usize) -> Vec<String> {
        if k == 0 {
            return Vec::new();
        }
        let Some(ref events) = self.state.events else {
            return Vec::new();
        };
        let evs: Vec<&GameEvent> = events.iter().filter(|e| self.visible_event(e)).collect();
        let start = evs.len().saturating_sub(k);
        evs[start..]
            .iter()
            .map(|e| self.fmt_game_event(e))
            .collect()
    }

    pub fn visible_event(&self, e: &GameEvent) -> bool {
        match e.kind.as_str() {
            "private" => matches!(e.player, Some(EventPlayer::Single(p)) if p == self.human),
            "private_steal" => {
                matches!(e.player, Some(EventPlayer::Pair(a, b)) if a == self.human || b == self.human)
            }
            _ => true,
        }
    }

    pub fn fmt_game_event(&self, e: &GameEvent) -> String {
        self.fmt_event(e.player, &e.kind, &e.msg)
    }

    pub fn fmt_event(&self, player: Option<EventPlayer>, kind: &str, msg: &str) -> String {
        let st = self.style;
        let msg = second_person(msg, &self.state.names[self.human]);
        if kind == "private" || kind == "private_steal" {
            return st.fg_italic(&format!("  {msg}"), 213);
        }
        let col = match player {
            Some(EventPlayer::Single(p)) if p < PLAYER_COLORS.len() => PLAYER_COLORS[p],
            _ => 250,
        };
        let icon = event_icon(kind);
        if kind == "turn" {
            return st.fg_bold(&format!(" {msg}"), col);
        }
        if kind == "win" {
            return st.fg_bold(&format!(" {icon} {msg}"), 226);
        }
        format!(" {} {msg}", st.fg_bold(icon, col))
    }

    /// Labels of the builds `hand` pays for and that have a legal spot.
    pub fn buildable(&self, p: usize, hand: Option<&[i32; 5]>) -> Vec<&'static str> {
        let hand = hand.unwrap_or(&self.state.hands[p]);
        BUILDS
            .iter()
            .filter(|(name, cost, _)| (0..5).all(|r| hand[r] >= cost[r]) && self.has_spot(p, name))
            .map(|(name, _, _)| *name)
            .collect()
    }

    fn has_spot(&self, p: usize, name: &str) -> bool {
        let s = self.state;
        match name {
            "trail" => !s.legal_trails(p).is_empty(),
            "village" => !s.legal_villages(p, false).is_empty(),
            "town" => !s.legal_towns(p).is_empty(),
            _ => s.deck_size() > 0,
        }
    }

    /// `'Can build: town [tn] · village 1 trade away [t]'` for the main phase.
    pub fn build_status(&self, p: usize) -> String {
        let s = self.state;
        let ready = self.buildable(p, None);
        let ready_parts: Vec<String> = BUILDS
            .iter()
            .filter(|(n, _, _)| ready.contains(n))
            .map(|(n, _, c)| format!("{n} [{c}]"))
            .collect();
        let mut txt = if ready_parts.is_empty() {
            "Can build: nothing".to_string()
        } else {
            format!("Can build: {}", ready_parts.join(", "))
        };

        let ratios = s.ratios(p);
        let mut best_near: Option<(i32, &str)> = None;
        for &(n, cost, _) in &BUILDS {
            if !ready.contains(&n)
                && self.has_spot(p, n)
                && let Some(k) = trades_short(&s.hands[p], &cost, &ratios)
                && k > 0
            {
                // Strict `<` matches Python's `min(..., key=lambda x: x[0])` first-on-tie behavior.
                if best_near.is_none_or(|(bk, _)| k < bk) {
                    best_near = Some((k, n));
                }
            }
        }
        if let Some((k, n)) = best_near {
            txt.push_str(&format!(
                " · {n} {} away [t]",
                plural(k as usize, "trade", None)
            ));
        }
        self.style.fg(&format!("  {txt}"), 151)
    }

    /// `'unlocks town · gives up trail'` for a change of hand.
    pub fn hand_change(&self, before: &[i32; 5], after: &[i32; 5], p: usize) -> String {
        let b_list = self.buildable(p, Some(before));
        let a_list = self.buildable(p, Some(after));
        let gain: Vec<&str> = a_list
            .iter()
            .copied()
            .filter(|n| !b_list.contains(n))
            .collect();
        let lost: Vec<&str> = b_list
            .iter()
            .copied()
            .filter(|n| !a_list.contains(n))
            .collect();
        let mut parts = Vec::new();
        if !gain.is_empty() {
            parts.push(format!("unlocks {}", gain.join(", ")));
        }
        if !lost.is_empty() {
            parts.push(format!("gives up {}", lost.join(", ")));
        }
        if parts.is_empty() {
            "doesn't change what you can build".to_string()
        } else {
            parts.join(" · ")
        }
    }

    pub fn hand_chips(&self, hand: &[i32; 5]) -> String {
        (0..5)
            .map(|r| self.chip(r, hand[r]))
            .collect::<Vec<_>>()
            .join(" ")
    }

    // ---------------------------------------------------------------- layout

    pub fn screen(
        &self,
        vertex_ids: Option<&[usize]>,
        edge_ids: Option<&[usize]>,
        highlight: Option<&[usize]>,
    ) -> String {
        self.screen_with_width(term_width(), vertex_ids, edge_ids, highlight)
    }

    pub fn screen_with_width(
        &self,
        term_w: usize,
        vertex_ids: Option<&[usize]>,
        edge_ids: Option<&[usize]>,
        highlight: Option<&[usize]>,
    ) -> String {
        let mut board = self.board_lines(vertex_ids, edge_ids, highlight);
        let panel_w = 52;
        let log_lines = 6.max(board.len().saturating_sub(26));
        let panel = self.panel_lines(panel_w, log_lines);
        let bw = self.state.board.width;
        if term_w >= bw + panel_w + 2 {
            if panel.len() > board.len() {
                board.resize(panel.len(), " ".repeat(bw));
            }
            let total = board.len().max(panel.len());
            let mut out = Vec::with_capacity(total);
            for i in 0..total {
                let left = board.get(i).map_or("", String::as_str);
                let right = panel.get(i).map_or("", String::as_str);
                out.push(format!("{left}  {right}"));
            }
            out.join("\n")
        } else {
            let mut out = Vec::with_capacity(board.len() + 1 + panel.len());
            out.extend(board);
            out.push(String::new());
            out.extend(panel);
            out.join("\n")
        }
    }
}

fn edge_cells(x1: i32, y1: i32, x2: i32, y2: i32) -> Vec<(i32, i32, char)> {
    if x1 == x2 {
        let lo = y1.min(y2) + 1;
        let hi = y1.max(y2);
        (lo..hi).map(|y| (x1, y, '│')).collect()
    } else {
        let mx = (x1 + x2) / 2;
        let my = (y1 + y2) / 2;
        let ch = if (x2 - x1) * (y2 - y1) > 0 {
            '╲'
        } else {
            '╱'
        };
        vec![(mx, my, ch)]
    }
}

fn second_person_verb(word: &str) -> Option<&'static str> {
    match word {
        "builds" => Some("build"),
        "rolls" => Some("roll"),
        "receives" => Some("receive"),
        "collects" => Some("collect"),
        "trades" => Some("trade"),
        "steals" => Some("steal"),
        "plays" => Some("play"),
        "buys" => Some("buy"),
        "moves" => Some("move"),
        "discards" => Some("discard"),
        "takes" => Some("take"),
        "loses" => Some("lose"),
        "upgrades" => Some("upgrade"),
        "offers" => Some("offer"),
        "accepts" => Some("accept"),
        "declines" => Some("decline"),
        "WINS" => Some("WIN"),
        _ => None,
    }
}

/// `'You builds' -> 'You build'`, `'steals from You' -> 'steals from you'` when the human
/// kept the default name.
pub fn second_person(msg: &str, human_name: &str) -> String {
    if human_name != "You" {
        return msg.to_string();
    }
    let replaced = msg
        .replace("You's turn", "Your turn")
        .replace("You starts", "You start");
    let mut words: Vec<&str> = replaced.split(' ').collect();
    let mut subject = false;
    for i in 0..words.len().saturating_sub(1) {
        if words[i] == "You" || words[i] == "(You" {
            subject = true;
        }
        // 'You play Hoard on stone and takes 5': the verb after 'and' is yours too
        if (words[i] == "You" || words[i] == "(You" || (subject && words[i] == "and"))
            && let Some(verb) = second_person_verb(words[i + 1])
        {
            words[i + 1] = verb;
        }
    }
    let joined = words.join(" ");
    // Matches Python `re.sub(r"(?<![.!?] )(?<= )You\b", "you", joined)`.
    let bytes = joined.as_bytes();
    let mut out = String::with_capacity(joined.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"You")
            && i >= 1
            && bytes[i - 1] == b' '
            && !(i >= 2 && matches!(bytes[i - 2], b'.' | b'!' | b'?'))
        {
            let after = joined[i + 3..].chars().next();
            let word_boundary = after.is_none_or(|c| !c.is_alphanumeric() && c != '_');
            if word_boundary {
                out.push_str("you");
                i += 3;
                continue;
            }
        }
        let ch = joined[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
