# Changelog

## Unreleased

* **Admin-as-Player Parity, Stitch-Guided UI Refinement, Crash/Bug Fixes & Backend Hardening:**
  * **Admins play like any other user:** Passkey identity and `hexfield_host` admin privileges are now cleanly orthogonal. Admins can sign in or create their own auto-approved passkey account directly from the **Accounts & Admin** modal (which also features a clear **Pending approval** `Approve` / `Reject` section), syncing their games, preferences, and display name identically across all devices while approving/rejecting other players.
  * **Stitch-guided tabletop, Preferences & Set the Table polish:** Fixed Deep Study `.right` rail overlapping the bottom `.tray` / `End turn` button on `900–1679px`, tightened the left player/income/bank rail so all panels fit cleanly without clipping, fixed `#dlg-new`'s `630px` ID override & mobile `autofocus` scroll jump, simplified **Preferences** into a single 3-card **Experience & Coaching** row with contextual Kid toggles and auto-collapsing **Voice Studio** (fitting cleanly inside 900px), removed duplicated settings checkboxes from the Game Log (keeping `Shift+F/O/C/M` working directly on preferences), unified top-bar voice/alert icons to crisp SVGs, fixed keycap badge overflow/`␣E` overlap, fixed `.p-race` grid columns for 8 ★ and 12 ★ games, and enabled `touch-action: none` for zoomed iPad board panning.
  * **Bug fixes & parity across Web, Offline WASM, and CLI:** Fixed the Opening Drill `prod.byRes` crash, CLI `--friendly-bandit` panic & missing `--harbormaster`/`replay_cmd` flags, spectator game-over seat-0 coach review leak (`view()`/`spectator_view()` unified), offline WASM bot-step save throttling & eviction flushing, `WebGame::rematch` double-click race & quota pruning, `server.rs` `export`/`branch` live-game flushing & `"online"` branch mode normalization, `resume`/`branch` `"lan"`/`"own"` parity, stale `trade.sent` & 5–6P trade shortcut collisions, Voice 4.5s online repeat & bot-offer misread, Fun Kid Coach unsolicited bot-offer auto-hint, Daily Island consecutive-day streak, `Master Swapper` trade tracking, `signOut()` prefs flush race, and `TableCore::game_story()` caching/accuracy.
* **Expressive Voice Picker, Account-Synced Preferences, Kid Profile & Fun Owl Kid Coach:**
  * **Voice Studio (`#dlg-prefs`):** Added 5 expressive narrator styles (**🌟 Cheerful**, **🏴‍☠️ Captain**, **🤖 Robot**, **🧚 Gentle**, **📢 Classic**) with personality-tailored prompts and build/award/win cheers, a **Device Voice** picker (`speechSynthesis.getVoices()`, ranked for natural/enhanced voices), and an instant **🔊 Preview** button.
  * **Remember all preferences across account & devices (`POST /api/prefs`, `GET /api/me`):** Added rollback-safe `user_prefs` storage in `accounts.db` (`ON DELETE CASCADE`) syncing all user preferences (profile, coach, piece color, explorer emblem, voice style/voice, sound, speed, auto-roll, marks, mute) and saved New Game defaults across every device when signed in, plus automatic local persistence when signed out or offline.
  * **Kid Profile (Kid-Only Mode) & Fun Kid Coach (`🦉`):** Made **🌟 Kid Profile** a profile setting in Preferences that makes the entire app kid-only (hides adult controls & mode switchers, simplifies **Set the Table** into 4 kid-friendly adventures, shows the Sticker Shelf in Progress). Added an opt-in **🦉 Fun Kid Coach (Helpful Owl)** toggle for Kid Mode that provides a cheerful **Help** button with kid-English move tips, single-spot golden highlights, one-tap **Do it for me!**, voice narration, and friendly swap advice — while keeping strictly zero unsolicited hints whenever off.
* **iPad & Tablet Tabletop Overhaul (Zero-Overlap Split-Stage Trading & iPadOS Ergonomics):**
  * **Zero-overlap Split-Stage Trading (`body.drawer-open`):** Opening **Swap cards / Trade** or an incoming trade offer on tablets and laptops (`≥900px`) smoothly compacts the left player stack into a sleek 72px vertical avatar pill rail (with glowing active ring, card count badge, and star score) and glides the entire hex island into the unobstructed center-left ocean beside the floating frosted-glass Swap stage — keeping 100% of hexes, docks, and villages visible while trading.
  * **iPadOS safe-area & fullscreen corner protection:** Added `env(safe-area-inset-*)` and coarse-pointer top clearance across `≥900px` layouts so iPadOS clock, battery, and Safari's native top-left fullscreen `×` button never collide with the brand or utility capsules; softened the active fullscreen toggle to match the frosted-glass chrome.
  * **iPad-tuned proportions & tactile polish:** Tightened tablet player medallions (`206px`–`226px`), enlarged finger-friendly hand cards with embedded top-right count pills and consistent Title Case labels across both rows of `Swap cards` (fixing WebKit's inline `text-transform: capitalize` quirk), styled **Trade / Swap** in distinct sea-teal glass separated cleanly from **Done / Roll**, and anchored floating trade drawers cleanly between `.topbar` and `.tray`.
* **Preferences Panel (`Shift+P`), Redesigned Set the Table & Online Resilience:**
  * **User Preferences modal (`#dlg-prefs`, `Shift+P`):** Dedicated settings dialog accessible from the top bar and **Set the Table** featuring live Piece Color & Explorer Emblem pickers with a real-time **Table Preview** medallion (instant board & player recoloring), selectable **Experience & Coaching** cards (*Full + Coach*, *No Coach*, *★ Kid Mode*), and **Table Comfort & Accessibility** toggles (sound effects, Kid read-aloud voice, bot speed, auto-roll, mute bot trade offers, online turn alerts, and colour-blind marks) that save automatically.
  * **Redesigned Set the Table (`#dlg-new`):** Streamlined 5-card **Quick Start** strip, 2-column **Table Setup** bento with live bot-strength descriptions, and a collapsible **Table Rules** accordion with a live summary pill (keeping per-game rules separated from persistent user preferences).
  * **Mid-game bot takeover (`POST /api/replace_bot`):** Online hosts can convert an absent human seat to a bot mid-game with a two-tap confirm on that player's medallion, revoking the absent seat's bearer key and continuing smoothly.
  * **Friendly online turn clock (`turn_seconds`):** Optional `60s` / `90s` / `2m` per-turn countdown for online games (preserved across rematches) rendered on the active player's medallion with a subtle 15-second chime.
  * **Offline → Account save sync:** When signed into an `--accounts` server, **Games → Saved games** detects unsynced local IndexedDB offline saves and offers a one-click **Sync to account** banner.
* **Strategy & Replayability (Daily Island, Opening Drill, Dice Luck Stats, Harbormaster & Match Share):**
  * **Daily Island (`YYYYMMDD` global seed):** One-tap **🗓️ Daily Island** preset in **Set the Table** (works identically online and offline via WASM) with local streak tracking and completion status.
  * **Opening Setup Drill ("Draft Trainer"):** One-click **Opening drill** button in **Set the Table** that grades your 2 opening village placements (`S`/`A`/`B`/`C`) against the engine's top choices, breaks down your starting resource pip spread, and lets you deal the next board in one click or play the game out.
  * **Dice Luck vs. Expected Production (`GET /api/dice` & finish summary):** Shows actual cards received vs. exact mathematical expectation from board pips across rolls in both **Dice statistics (`Shift+S`)** and the finish screen.
  * **Harbormaster variant (`--harbormaster` / `harbormaster`):** Off-by-default award (+2 fame for 3+ dock points: 1 per village, 2 per town on a dock) with AI awareness, anchor medallion badge, and backward-compatible saves.
  * **One-click Shareable Match Card:** **Copy result** button on the finish screen formatting a crisp text/emoji match summary for chat.
* **Kids & Family Magic:**
  * **Piece color & explorer emblem picker:** Choose your favorite seat color (auto-swapping cleanly without duplicate colors on the board) and an explorer emblem (`🦊`, `🦁`, `🐢`, `🦉`, `🐘`, `🐬`, `🚀`, `👑`) in **Set the Table**.
  * **Kid Trophy & Sticker Shelf (`static/js/trophies.js`):** 8 local collectible milestone stickers (*First Victory*, *3-Win Streak*, *Town Builder*, *Trailblazer*, *Island Guardian*, *Master Swapper*, *Star Collector*, *Grand Explorer*) with golden unlock celebrations on the finish screen and a dedicated **Sticker Shelf** in **Games → Your progress**.
  * **Interactive 2-minute Guided First Game (`static/js/tutorial.js`):** Opt-in **Learn to play** button in **Set the Table** and **Help (`?`)** that launches a real beginner game with a floating 4-step guide card (zero unsolicited hints outside the guide).
  * **Optional Kid Mode Read-Aloud Voice & friendly bot reaction bubbles:** Off-by-default Web Speech API voice helper (`🗣️`) for early readers, plus brief, non-hint reaction bubbles off bot medallions in Kid Mode.
  * **Family Table pass-and-play & Safe Hands (`discard_limit`):** Per-seat `★ Kid` checkboxes in pass-and-play auto-switch between Kid Mode and Full Mode as the device changes hands; added optional **7-roll discard** rule (`Classic >7`, `Safe Hands >9`, or `Off`, CLI `--discard-limit`, omitted from saves when default; `Safe Hands >9` enabled in **★ Kid Mode** preset).
* **Online multiplayer quality of life (Rematch, Preset Emotes, Background Turn Alerts & Spectator Mode):**
  * **One-click Rematch (`POST /api/rematch`):** Hosts can deal a fresh board for the exact same table straight from the finish screen — preserving every seated player's name and bearer key so connected online guests and spectators transition automatically without re-sharing invite links.
  * **Preset kid-safe table emotes (`POST /api/emote`):** Quick 6-reaction picker (`👋`, `🤝`, `🎉`, `😅`, `🎲`, `👏`) with per-seat cooldown and floating medallion bubbles (ephemeral, zero free-text moderation surface).
  * **Background turn alerts:** Opt-in browser notification toggle (`🔔`) + subtle background turn chime when your turn arrives in an online game while the tab is hidden.
  * **Read-only Spectator Mode (`?g=<id>&watch=1`):** Shareable watch link from the lobby (and **Watch live** button on full-table invite links) showing the live board and public log with all private hands, hidden landmarks, and private events strictly masked until game over.
* **Tabletop tactile polish & end-of-game story:**
  * **Touch pinch-to-zoom & pan:** Added two-finger pinch-to-zoom, single-finger pan while zoomed, and a compact top-right reset pill on phones and tablets (great for 5–6 player 30-hex boards).
  * **Trade & steal card animations, mobile haptics, and Screen Wake Lock:** Extended flying-card animations to bank trades, player trades, and steals; added subtle `navigator.vibrate` tactile cues synced to the sound toggle; and kept mobile screens awake during active games via Screen Wake Lock.
  * **End-of-game Fame chart, fun awards & Practice Biggest Miss:** Added an inline SVG **Fame over rounds** line graph and lighthearted table awards (*Master Builder*, *Trade Mogul*, *Resource Magnet*, *Bandit Magnet*) to the finish screen (Full Mode and Kid Mode), plus one-click **Practice biggest miss** / **Retry here** branching when Coach is on.
* **Friendly Bandit & configurable victory target (`win_fame`):** Added optional **Friendly bandit** (protects players at ≤2 public fame from being blocked or stolen from; on by default in the **★ Kid Mode** preset) and **Play to** (`8 · Quick` / `10 · Classic` / `12 · Long`) options across browser, offline WASM, and terminal (`--friendly-bandit`, `--target`). Both remain off/default in standard games so existing v2/v3 saves and seeds stay bit-for-bit compatible.
* **Offline browser bot play & installable PWA (WebAssembly + Service Worker + IndexedDB):**
  * **Zero-dependency Rust → WebAssembly engine (`wasm/` & `src/web/local.rs`):** Compiles the exact same Rust rules engine, bots, coach, replay engine, and lossless v3 save format (`Record`) to `wasm32-unknown-unknown` (`hexfield.wasm`, served gzipped with `application/wasm` and `'wasm-unsafe-eval'` CSP) without `wasm-bindgen` or any new Cargo/npm dependencies.
  * **Full offline experience in a Web Worker (`static/js/offline-worker.js`, `static/js/offline.js`):** Solo vs. bots, pass-and-play, coach hints/evaluations, non-blocking background post-move reviews, undo, replays, cross-game progress stats, and lossless JSON import/export all run offline in the browser with saves persisted in IndexedDB (separate from online seat tokens).
  * **Hybrid online/offline UX & PWA (`static/sw.js`, `static/manifest.webmanifest`):** Signed-in hosts and local `hexfield-web` users continue using the server when online; unauthenticated or unapproved visitors on `--accounts` servers can click **Play offline against bots** directly from the account dialog; and losing connectivity automatically activates offline mode from the Service Worker cache (with an installable PWA manifest/icons and a top-bar **Offline** reconnect pill).
* **Revolutionary Trade & Swap Stage, maximum-height Living Tabletop, and counter-offers in all modes:**
  * **Trade & Swap Stage (`#dlg-trade` & `#dlg-botoffer`):** Reimagined trading from a form/matrix into a tactile smoked-glass **Exchange Stage** featuring live side-by-side **You give ⇄ You want** card wells (with tap-to-remove chips and instant `+ Unlocks …` build-impact badges), rich resource-tinted persistent 5-card selector strips (zero mobile flicker), circular player-avatar **Table Responses** (one-click emerald **Swap!** and brass visual counter-offer **Take it** pills), golden 1-click **Bank & Docks** pill bars, segmented **Players / Bank & Docks** tabs on phones, and a matching avatar-headed incoming offer stage with visual counter-offers enabled in every mode (including Kid Mode).
  * **Maximum-height island with floating left player medallions:** Moved desktop player medallions into a sleek floating left stack (with circular seat-colored initial avatars, golden `★` scores, 10-pip progress bars, and full untruncated names) and removed the top-center bar so the hex island rises to the top edge for ~48% more area on laptops, while keeping the 3-zone floating bottom stage (**Dice & Turn** | **Elevated Physical Cards** | **Craft & Action Capsule**).
* **Live server update notification:** Server responses emit `X-Hexfield-Build` whenever `HEXFIELD_BUILD` is set; active browser clients passively detect build changes on every `/api/*` call (and via lightweight `/healthz` checks on boot, tab focus, and every 60s when visible) and show a persistent, non-intrusive **Update available** toast with a one-click **Refresh** button without interrupting mid-turn play.
* **Zero hints when Coach is off, Undo to last user action, mobile toast clearance & UI consistency:**
  * **Zero board/tooltip/dialog hints:** Removed vertex pip-sum numbers (`#board .v-pips`), heat-shaded rings (`t-hi`/`t-lo`/`--heat`), bandit pip-loss chips (`#board .rb-chip`), bandit hex color hints, hover pip math, `"Space for aids"` copy, and game-over decision misses whenever Coach is off (`No Coach` and `Kid Mode`), and kept boards raw on touch devices so unsolicited pip circles never clutter the board or overlap dock badges.
  * **Undo rewinds to the last real user action:** Auto-roll no longer pushes a fake human undo checkpoint (matching the CLI), pending auto-roll timers are cancelled on Undo, and bot delays interrupt immediately so one Undo click rewinds past bot turns and auto-roll straight to your actual last move.
  * **Mobile toast placement:** Moved phone toasts above the bottom tray / active sheet so toasts (including `"Undid: …"`) never cover the top bar or Undo button.
  * **100% UI/UX consistency:** Matched `.pill.mine` border/glow to the active seat color (`--pc`), removed the stray solo-mode `.p-due` corner dot on phone player cards, aligned and labeled all 5 phone tray buttons across every mode, preserved active toggle pill styling on mobile, unified Kid Mode onto the same Slate-Teal design tokens/radii/target dots, and disabled discrete `<dialog>` transitions across all mobile dialogs.
* **Mobile trade sheet stability:** Eliminated trade/counter-offer bottom-sheet flicker on phones by keeping the 5-card picker DOM and WebP `<img>` elements persistent across taps and background state polls, diff-guarding bank/summary/reply updates with `setHTML`, stopping empty `#toasts` top-layer popover churn on dialog resize, disabling bottom-sheet discrete open transitions on `<900px`, and stabilizing bottom-sheet max-height with `svh`.
* Eye-friendly Mediterranean Slate-Teal color & contrast redesign:
  * **Glare-free figure-ground hierarchy:** Replaced the bright pale-cyan ocean and white-glare HUD with a calm, desaturated Mediterranean slate-teal sea (`#244550` → `#102027`) and frosted slate-ink HUD panels (`#eef2f3` alabaster ink at 13:1+ WCAG AAA contrast, `#a6bbc4` secondary ink at 7.4:1 AAA), letting the sunlit illustrated island float effortlessly with zero eye strain.
  * **Terrain harmonization & unmistakable piece separation:** Gently harmonized WebP terrain tiles with softer warm parchment seams (`#e8dfce` at 56%), deeper token shadows, and vibrant 6-player seat colors (Coral, Azure, Amber-Gold, Orchid-Violet, Mint, Rose — replacing muddy brown and black so no player blends into terrain or collides with the obsidian Bandit) with crisp ivory halos.
  * **Instant action affordance:** Affordable build buttons glow in warm sunlit amber (`#efb36e` with `#141e22` 9.2:1 AAA ink), Trade uses calm sea-teal, and unavailable controls recede cleanly while remaining readable across desktop, tablet, phone, and Kid Mode.
* Kid Mode (`Shift+X`), Coach off switch (`Shift+K`), and rotating Indian bot names:
  * **Kid Mode (`Shift+X` & ★ Kid Mode preset):** Transformed the ultra-simple UI into a kid-first tabletop experience — 1-tap **★ Kid Mode** preset in **Set the Table** (3 Easy bots, balanced beginner map, balanced dice, simple UI), sunlit ocean palette, uniform glowing build spots with zero hints or spot ratings, golden star progress bars to 10, manual dice rolling (with tappable dice and bouncy **Roll dice!** button), warm jargon-free prompts, simplified swap & discard dialogs, confetti celebrations on builds/awards/wins, a celebratory star game-over scoreboard, and labeled phone build buttons.
  * **Rotating Indian bot roster:** Replaced the 6 static bot names with a 24-name Indian roster (`Aarav`, `Ananya`, `Arjun`, `Diya`, `Kabir`, `Kavya`, `Rohan`, `Meera`, `Vikram`, `Priya`, `Dev`, `Nisha`, `Pranav`, `Tara`, `Aryan`, `Riya`, `Nikhil`, `Sanya`, `Karan`, `Isha`, `Varun`, `Aditi`, `Raghav`, `Naina`) that rotates cleanly across consecutive games and online bot fills without repeating until the full roster cycles.
  * **Coach Off (`Shift+K`):** Added a **Table & coach** selector in **Set the Table** (`Full + Coach`, `No Coach`, `Kid Mode`) and a live **Coach Off** control (`Shift+K`) that disables server move reviews, hints, eval bar, review toasts, discard suggestions, spot rankings, quick-unlock trade recommendations, Hoard/Windfall suggestions, and trade-offer coach spoilers.
* Desktop full-screen tabletop & mobile ergonomics:
  * **Full-bleed desktop ocean canvas (`≥900px`):** the ocean and cartographic chart fill the entire viewport edge-to-edge behind frosted-parchment HUD panels and a fixed-geometry floating action dock, with smooth island reframing (`stageViewBox`) on rail/fullscreen/replay changes and zero layout shift on turns, mouse/keyboard switching, or transient trade/offer drawers.
  * **Global keyboard shortcuts & Full Screen Theater (`Shift+Z`):** global capture-phase routing so Full Screen (`Shift+Z`), tabletop toggles (`Shift+F/O/C/M/R/B`), Help (`?`), Dice (`Shift+S`), Games (`Shift+G`), New Game (`Shift+N`), bot-offer Hints (`H`), and desktop zoom (`+`/`-`/`0`) work across non-forced dialogs, replays, sliders, and buttons; plus a collapsible **Table Desk** right rail on `≥1680px` monitors and full-height left rail on `≥1400px`.
  * **Desktop board camera & Bank spotlights:** opt-in zoom (`+`/`-`/`0`, mouse wheel toward cursor, double-click sea, and discreet top-right zoom pill) with bounded drag-to-pan when zoomed, plus resource cross-highlighting on Bank hover.
  * **Phone refinements (`<900px`):** dock-clear top-left dice pill across 4P and 6P boards, `viewport-fit=cover` and `env(safe-area-inset-*)` support for notched phones and bottom-sheet drawers, frosted sticky tray lift, and larger top-bar touch targets.
* Browser UX overhaul:
  * **Tactile tabletop audio:** zero-dependency procedural Web Audio Foley cues for dice rolls, 7/bandit alerts, resource payouts, wooden builds, town upgrades, brass trades, ventures, awards, and turn starts, with a top-bar mute toggle.
  * **1-click smart trading & quick-fill offers:** the status bar and Trade desk surface the optimal 1-click bank/dock trade to unlock your highest-priority build, build buttons show a `1⇄` badge when 1 trade away, unavailable bank rows collapse into a compact summary bar, and **Offer to players** includes one-click **For Trail / Village / Town / Venture** quick-fill chips.
  * **Interactive board cross-highlighting & build previews:** hovering any hand card or income row spotlights matching resource hexes and 2:1 docks; hovering any income number spotlights all matching dice hexes; hovering a player card isolates their network on the board; hovering a build button previews its card spend/shortfall in your hand and legal spots on the island.
  * **Clearer hierarchy & zero overlaps:** 5-chip player telemetry cards (cards, ventures, rangers, trail, income/roll), inline roll payout chips on the dice tray (which now glides clear of laptop trade drawers), card-style Coach move reviews with clickable board comparison and clickable mistake toasts, quick-start presets in **Set the Table**, a top-bar bot speed pill, quiet-until-keyboard keycap badges that never overlap button labels, and non-clipping mobile cost pips and ocean-corner dice pill.
* Full Rust rewrite (Edition 2024, `rustc 1.100.1+`) of the game engine, AI/coach,
  terminal UI (`hexfield`), web server (`hexfield-web`), backup tool, and multi-core
  self-play/tuning binaries (`selfplay`, `tune`), backed by minimal pinned Cargo
  dependencies (bundled SQLite via `rusqlite`, Axum/Tokio HTTP, pure-Rust `p256` WebAuthn,
  and `flate2`/`tar`). The vanilla HTML/CSS/JS browser client is unchanged (zero build
  step) and now lives in `static/`.
* Performance & AI parity: preserves identical bot behavior and strength (180-game
  self-play: `hard` wins 73.9%, 95% CI 67–80% against `medium` and `easy`) while running
  ~25× faster than the Python implementation.
* Full data & seed compatibility: bit-for-bit CPython MT19937 RNG (including lossless
  129-bit+ seeds), unchanged v2 and v3 saved-game replay compatibility, unchanged
  `accounts.db` SQLite schema and WebAuthn passkeys, and identical
  `hexfield-YYYYMMDDTHHMMSSZ.tar.gz` backup archives for seamless upgrades on existing
  deployments.
* Hosting & containers: `hexfield-web` provides built-in `--healthcheck` and
  `--backup <SOURCE> <DEST>` container modes (replacing Python `urllib` and
  `python -m hexfield.backup`). The multi-stage slim Debian Docker image keeps UID `10001`,
  `/data` and `/backups` volume layout, Compose hardening, and restore commands intact.

## 3.1.0

* Browser UI: redesigned around a light daylight-atlas theme (zero external fonts or
  requests) with 22 locally bundled Retina WebP illustrations (two terrain tiles per biome
  with sunlit center clearings, framed resource cards across hand/trade/dialogs/docks/costs,
  and venture chronicle plates), an engraved sea compass rose, turned-ivory number discs,
  an obsidian-ink fourth seat, and a refined bandit pawn.
* Adaptive desktop layouts: wide monitors (`≥1680px`) switch to a zero-popup three-column
  cockpit with live **Game Log** below **Bank** on the left, a centered player tray under
  the island, and permanently live **Trade** (swapping inline to incoming offers,
  **Discard**, and **Hoard/Windfall** picks) above **Coach** on the right. Laptops
  (`900–1679px`) keep a Pure Table view with board-visible Trade/offer side drawers, a
  collapsible **Coach** / **Log** study rail (`H` or replay), a position balance bar, board
  hint badges, verdict ticks on the replay scrubber, and dock-alternative hints on incoming
  offers. **Your progress** highlights your biggest decision leak.

* Hosting: a deploy no longer takes the server down while the backup runs; the old server
  serves until the new one replaces it. A failed deploy goes back to the last release that
  turned healthy, and a dropped SSH connection rolls nothing back.
* Dice, steals and venture cards are drawn from the system's secure random source as they
  happen and written into the save, instead of following from the seed: nobody, not even
  whoever reads the seed, can know a roll before it is made. An undo still gets the same
  outcomes back, so it can't reroll. New games get a 128-bit seed, so every fair board can
  come up (the 5-6 player board's 6s and 8s are now dealt evenly too). The seed deals the
  board and the table, and shows once the game is over: **Play this board again** deals
  the same board with new dice. Games saved before still replay exactly.
* Online games: resuming one no longer hands the host the other players' seat keys; until
  the game is over its replay shows only your own seat, and its export, **All cards** and
  **Play on from here** wait for the end. After a server restart guests get back in with
  their own key.
* The server holds at most 8 long polls per network and gives each IPv6 /64 one request
  allowance; only the host may send a large request body.
* A bot's reasons for its trade offers survive a resume, and a backup taken while the
  server saves stores every game whole.
* Hosting: the repository moved to `pungoyal/hexfield`, so the image is now
  `ghcr.io/pungoyal/hexfield`. `GET /healthz` names the build it runs, and
  `python -m hexfield.backup SOURCE DEST` writes a Hexfield home to one `.tar.gz` (the
  production stack runs it before every start).
* Picking a spot (setup, a build mode, the bandit) starts on a raw board: every open spot
  looks the same, with no letters, pip totals or best spot. Press Space to show them for that
  decision; Space again builds on the best spot. Phones keep showing pips.
* The game shows who it is waiting for: their card pulses, the status line names them,
  and online the tab title says "Your move".
* Online, a trade offer unanswered for 30 seconds counts as declined.
* Phones: the whole game fits one screen. A slim bar, the players as a strip of counters
  (tap for the full cards), the board from edge to edge, your cards as five counters, the
  builds and one big button. News is a single line across the top, never over the line
  that says what to do.

## 3.0.0

Games saved by 2.x no longer load (see the renaming below). They are kept on disk; the saved
games list says how many there are, and opening one says which version wrote it.

* Phones: the turn recap and the replay controls sit under the board instead of on it,
  saved games are a list of cards with every action in reach, a hint button sits beside
  End turn, the panels follow in the order you look things up (players, coach, income,
  bank, log), and board spots are larger under a finger. The new game dialog and the bank
  trades no longer run off the screen or lose their explanations.
* Toasts keep clear of open dialogs and of the status line, and the result screen opens
  without any on top of it. Its five actions wrap instead of sliding out of the dialog.
* Take-backs in shared games: your own last decision, until someone else has decided.
  Around one screen it asks first; online every other player has to allow it.
* **No bot offers** (`Shift+M`): bots stop asking you to trade.
* Number markers, docks and the bandit have a quiet look of their own: flat paper plaques
  with ink numbers and a five-dot gauge of how often each is rolled (the two busiest
  numbers are heavier and warmer, nothing glows), and a plain dark tent for the bandit.
* Choosing Online or Pass and play keeps the table at four players unless you pick the bots
  yourself, and the dialog says what that mode is. An online host called "You" is "Host".
* Space ends the turn once nothing else is left to do.
* The coach's numbers are said one way everywhere: accuracy is the share of decisions rated
  best or good, and "fame given up" (1.00 is about one village) replaces "fame-eq".
* Saved games show the bots' strength and the seed, and unfinished ones can be deleted
  together.
* Runs on Python 3.11 and newer (CI tests 3.11 and 3.15), and the Dockerfile builds for the
  machine it is built on instead of arm64 only.

* Accounts for a public server (`--accounts`). Anyone can sign up with a passkey, with no
  password or email, and join the games they're invited to under their own name. Joining
  needs an account. The admin, whoever holds the host key, chooses which accounts may host,
  and each host sees only their own saved games. Passkeys are checked with the standard
  library alone (ES256), and accounts live in `accounts.db` beside the saved games.
  hex.vaari.dev runs with accounts on.
* `--behind-proxy`: behind a reverse proxy on another machine or container, the request
  allowance goes by the client's address in `X-Forwarded-For` instead of the proxy's, so
  players no longer share one allowance. hex.vaari.dev uses it.

* Hexfield is open source under the MIT license.
* CI uses Node 26 and the latest GitHub Actions, and runs on arm64.
* The published Docker image is linux/arm64, on `python:3.15-slim`.
* Deployment to hex.vaari.dev. Every push to `main` that passes CI publishes
  `ghcr.io/vaari-dev/hexfield`. With `DEPLOY_ENABLED` set, CI deploys it over SSH as its own
  Compose project behind the shared Caddy, writes the server's settings from GitHub, waits
  for the health check and puts the previous release back if it fails.
* Keys never appear in a URL, so a reverse proxy's access log can't record them. The
  browser sends its seat key in an `Authorization: Bearer` header instead of `?t=`, and the
  host link is `/#host=<key>`: the page posts the key to `/api/host` and drops it from the
  address bar. `/?host=` and `?t=` no longer work; an open tab picks up the change when
  reloaded.
* Hexfield has its own names. Resources: timber, clay, wool, grain and stone. Pieces:
  village, town and trail. Ports are docks, the desert is the badlands and the robber is
  the bandit. Development cards are ventures (ranger, pathfinder, hoard, windfall and
  landmark), victory points are fame, and the awards are Great Trail and Great Patrol.
  Terminal shortcuts follow the new names: `t c w g s` for resources, `v`, `tn`, `tr` and
  `vn` to build, `rg` and `pf` for the cards. Games saved by earlier versions no longer
  load.
* The board no longer zooms in on clustered choices (the trail beside a new village, a
  free trail, a town): the whole island stays in view for every decision.
* Ventures take the emphasis instead. A playable venture rises out of the tray, larger
  and ringed in gold, springing up once as it becomes playable, while the rest of the
  hand steps back. Pointing at a venture, focusing it or pressing and holding it opens
  a close-up with what it does and whether it can be played now. The status line names
  the ventures you can play and their keys, and the reason a venture is blocked sits on
  the card's edge instead of over its picture.

## 2.1.0

Web client

* On your move, the controls that advance the game are drawn larger, board targets arrive
  best-first, and the camera zooms onto clustered choices.
* All artwork is illustrated vector art drawn in the browser: a unique landscape per hex,
  coast and ports, shaded pieces, number tokens, card faces and dice.
* Undo is `U` on every screen.

Server

* Host key (`--host-key` / `HEXFIELD_HOST_KEY`) for servers you can't sit at, `--allow-host`
  for domain names, a Dockerfile, `GET /healthz`, clean stop on SIGTERM.
* Refuses unknown `Host` names (DNS rebinding) and cross-site posts; a proxied request is
  never treated as the host machine.
* Someone who is not the host only finds a game through its invite link.
* Content security policy and related headers on every response.
* Per-address request allowance, a cap on requests in flight, and a socket timeout.
* Static files are sent gzipped with an `ETag` and revalidated instead of re-downloaded.
* `--verbose` access log (seat keys left out); error details stay on the server.
* The saved-games folder is created private to your user.

## 2.0.0

Saved games and replays, 5-6 players, pass-and-play and online multiplayer, counter-offers,
bot styles, balanced dice, and the self-play and tuning tools.
