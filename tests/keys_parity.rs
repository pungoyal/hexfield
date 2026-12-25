//! Keyboard input parity tests (port of `tests/test_keys.py`).
//!
//! Ensures hex letters avoid every single-key command, `data-key` shortcuts are unique per
//! UI scope in `index.html`, Undo is always `U`, and `keys.js` `KEY_ABC` covers all free
//! letters starting on the home row (`a`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use hexfield::board::{Board, HEX_LETTERS};

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn extract_data_keys(html: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let needle = "data-key=\"";
    let mut rest = html;
    while let Some(pos) = rest.find(needle) {
        rest = &rest[pos + needle.len()..];
        if let Some(end) = rest.find('"') {
            keys.push(rest[..end].to_string());
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    keys
}

fn html_scopes() -> HashMap<String, Vec<String>> {
    let html = fs::read_to_string(repo_root().join("hexfield/web/static/index.html"))
        .expect("read index.html");
    let marker = "<!-- ============ dialogs";
    let (main_part, dialogs_part) = html
        .split_once(marker)
        .expect("dialogs marker in index.html");

    let mut scopes = HashMap::new();
    scopes.insert("main".to_string(), extract_data_keys(main_part));

    let mut rest = dialogs_part;
    while let Some(start) = rest.find("<dialog id=\"") {
        rest = &rest[start + "<dialog id=\"".len()..];
        let Some(id_end) = rest.find('"') else { break };
        let id = rest[..id_end].to_string();
        rest = &rest[id_end + 1..];
        let Some(open_end) = rest.find('>') else {
            break;
        };
        rest = &rest[open_end + 1..];
        let Some(close_pos) = rest.find("</dialog>") else {
            break;
        };
        let body = &rest[..close_pos];
        scopes.insert(id, extract_data_keys(body));
        rest = &rest[close_pos + "</dialog>".len()..];
    }
    scopes
}

fn web_shortcuts() -> HashSet<char> {
    html_scopes()["main"]
        .iter()
        .filter_map(|k| {
            let mut chars = k.chars();
            let c = chars.next()?;
            if chars.next().is_none() && c.is_ascii_uppercase() {
                Some(c.to_ascii_lowercase())
            } else {
                None
            }
        })
        .collect()
}

fn cli_single_letter_commands() -> HashSet<char> {
    // Check hexfield/cli.py if still present (same commands as Rust CLI).
    let py_path = repo_root().join("hexfield/cli.py");
    if let Ok(py) = fs::read_to_string(&py_path)
        && let Some(start) = py.find("def common")
    {
        let block_all = &py[start..];
        let end = block_all[1..]
            .find("\n    def ")
            .map_or(block_all.len(), |i| i + 1);
        let block = &block_all[..end];
        let mut out = HashSet::new();
        for line in block.lines() {
            if !line.contains("cmd in (") && !line.contains("cmd == \"") {
                continue;
            }
            let mut rest = line;
            while let Some(q1) = rest.find('"') {
                rest = &rest[q1 + 1..];
                let Some(q2) = rest.find('"') else { break };
                let token = &rest[..q2];
                if token.len() == 1 {
                    out.insert(token.chars().next().unwrap());
                }
                rest = &rest[q2 + 1..];
            }
        }
        return out;
    }
    // Fallback list matching the CLI's single-letter common commands.
    ['q', 'h', 'b', 'r', 'e', 't', 'v', 'c', '?']
        .into_iter()
        .collect()
}

#[test]
fn hex_letters_cover_the_board_once() {
    let b = Board::from_seed(1u64);
    let labels: Vec<String> = (0..b.hex_count()).map(|h| b.hex_label(h)).collect();
    let unique: HashSet<&str> = labels.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), b.hex_count());
    for (h, s) in labels.iter().enumerate() {
        assert_eq!(b.hex_from_label(&s.to_ascii_lowercase()), Some(h));
    }
}

#[test]
fn keys_unique_per_scope() {
    for (scope, keys) in html_scopes() {
        let mut seen = HashSet::new();
        let mut dupes = Vec::new();
        for k in &keys {
            if !seen.insert(k) {
                dupes.push(k.clone());
            }
        }
        assert!(dupes.is_empty(), "{scope} reuses keys {dupes:?}");
    }
}

#[test]
fn undo_is_u_on_every_screen() {
    let scopes = html_scopes();
    assert!(web_shortcuts().contains(&'r'), "parsed the main screen");
    assert!(scopes["main"].iter().any(|k| k == "U"));

    let html = fs::read_to_string(repo_root().join("hexfield/web/static/index.html"))
        .expect("read index.html");
    let mut undo_buttons = 0usize;
    let mut rest = html.as_str();
    while let Some(pos) = rest.find("<button") {
        rest = &rest[pos..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..=end];
        if tag.contains("id=\"btn-undo\"") || tag.contains("dlg-undo") {
            assert!(
                tag.contains("data-key=\"U\""),
                "undo button missing data-key=\"U\": {tag}"
            );
            undo_buttons += 1;
        }
        rest = &rest[end + 1..];
    }
    assert!(
        undo_buttons >= 4,
        "expected >= 4 undo buttons, got {undo_buttons}"
    );

    for (scope, keys) in &scopes {
        let u_count = keys.iter().filter(|k| k.as_str() == "U").count();
        assert!(u_count <= 1, "{scope} claims U {u_count} times");
    }
}

#[test]
fn cli_commands_avoid_hex_letters() {
    let cmds = cli_single_letter_commands();
    assert!(cmds.contains(&'h'));
    let hex_set: HashSet<char> = HEX_LETTERS.chars().collect();
    let clash: Vec<char> = cmds
        .iter()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| hex_set.contains(c))
        .collect();
    assert!(
        clash.is_empty(),
        "terminal commands reuse hex letters: {clash:?}"
    );
}

#[test]
fn spot_letters_skip_shortcuts_and_start_on_the_home_row() {
    let js = fs::read_to_string(repo_root().join("hexfield/web/static/js/keys.js"))
        .expect("read keys.js");
    let marker = "const KEY_ABC = [...\"";
    let start = js.find(marker).expect("KEY_ABC in keys.js") + marker.len();
    let end = js[start..].find('"').expect("closing quote");
    let order = &js[start..start + end];

    let order_set: HashSet<char> = order.chars().collect();
    assert_eq!(order.len(), order_set.len(), "a letter appears twice");

    let shortcuts = web_shortcuts();
    let free: HashSet<char> = ('a'..='z').filter(|c| !shortcuts.contains(c)).collect();
    let covered: HashSet<char> = order_set.intersection(&free).copied().collect();
    assert_eq!(
        covered, free,
        "a free letter is missing from the spot-key order"
    );

    let first_free = order.chars().find(|c| free.contains(c)).unwrap();
    assert_eq!(first_free, 'a', "the best spot should be A");
}
