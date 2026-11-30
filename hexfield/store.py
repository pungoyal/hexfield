"""Saved games and coach statistics on disk.

Everything lives in one folder: $HEXFIELD_HOME, or ~/.hexfield. Each game is one JSON
file (see record.py), written atomically after every decision, so a crash or a
restart loses nothing. Statistics are worked out from the finished games; there is no
second database to keep in step.

On a server with accounts (see web/accounts.py) each account's games are in a folder of
its own, games/users/<account id>; `owner` names it. The default, "", is games/ itself:
the games of whoever runs Hexfield.
"""

import json
import os
import re
import secrets
import shutil
import tempfile
import time

from .record import READS, Record

KEEP = 200  # saved games kept; the oldest finished ones go first
ID_RE = re.compile(r"^[0-9]{8}-[0-9]{6}-[0-9a-f]{6}$")
OWNER_RE = re.compile(r"^[0-9a-f]{32}$")
PHASE_GROUPS = {
    "setup_village": "opening",
    "setup_trail": "opening",
    "main": "building and trading",
    "special_build": "building and trading",
    "free_trails": "building and trading",
    "pre_roll": "rangers",
    "move_bandit": "bandit",
    "discard": "discards",
    "offer": "trade offers",
}


def home():
    return os.environ.get("HEXFIELD_HOME") or os.path.join(os.path.expanduser("~"), ".hexfield")


def games_dir(owner=""):
    d = os.path.join(home(), "games")
    if owner:
        if not OWNER_RE.match(owner):
            raise ValueError("bad owner")
        d = os.path.join(d, "users", owner)
    os.makedirs(d, mode=0o700, exist_ok=True)  # the files hold seat keys: yours alone
    return d


def new_id():
    return time.strftime("%Y%m%d-%H%M%S") + "-" + secrets.token_hex(3)


def _path(gid, owner=""):
    if not ID_RE.match(gid or ""):
        raise ValueError("bad game id")
    return os.path.join(games_dir(owner), gid + ".json")


def save(gid, record, owner="", **live):
    """Write the game file (atomically: a reader never sees half a file)."""
    record.meta["updated"] = time.time()
    path = _path(gid, owner)
    fd, tmp = tempfile.mkstemp(dir=os.path.dirname(path), suffix=".tmp")
    try:
        with os.fdopen(fd, "w") as f:
            f.write(record.dumps(live=live))
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def online_owner(gid):
    """Whose saved online game `gid` is, or None: what lets its guests back in after a restart."""
    if not ID_RE.match(gid or ""):
        return None
    users = os.path.join(home(), "games", "users")
    owners = [""] + sorted(o for o in (os.listdir(users) if os.path.isdir(users) else []) if OWNER_RE.match(o))
    for owner in owners:
        try:
            with open(_path(gid, owner)) as f:
                d = json.load(f)
        except (OSError, ValueError):
            continue
        if isinstance(d, dict) and (d.get("meta") or {}).get("mode") == "online":
            return owner
    return None


def load(gid, owner=""):
    """-> (Record, live dict)."""
    with open(_path(gid, owner)) as f:
        d = json.load(f)
    return Record.from_dict(d), d.get("live") or {}


def delete(gid, owner=""):
    try:
        os.unlink(_path(gid, owner))
        return True
    except OSError:
        return False


def delete_owner(owner):
    """Remove every saved game of an account."""
    if OWNER_RE.match(owner or ""):
        shutil.rmtree(os.path.join(home(), "games", "users", owner), ignore_errors=True)


def _summary(gid, d):
    meta = d.get("meta", {})
    seats = d.get("seats", [])
    return {
        "id": gid,
        # shown once the game is over: an unfinished format 2 game's dice come from it
        "seed": str(d.get("seed")) if meta.get("result") else None,
        "created": meta.get("created"),
        "updated": meta.get("updated"),
        "mode": meta.get("mode", "solo"),
        "finished": bool(meta.get("result")),
        "result": meta.get("result"),
        "coach": meta.get("coach"),
        "players": [
            {"name": x.get("name"), "kind": x.get("kind"), "level": x.get("level"), "style": x.get("style")}
            for x in seats
        ],
        "options": d.get("options", {}),
        "moves": sum(1 for e in d.get("entries", []) if e and e[0] == "a"),
        "round": meta.get("round", 0),
    }


_versions = {}  # (path, mtime, size) -> the save format of that file, so a list doesn't parse every file every time


def _files(owner):
    """[(mtime, gid, path, size)] of the game files here, newest first."""
    d = games_dir(owner)
    files = []
    for name in os.listdir(d):
        if name.endswith(".json") and ID_RE.match(name[:-5]):
            path = os.path.join(d, name)
            try:
                st = os.stat(path)
            except OSError:
                continue
            files.append((st.st_mtime, name[:-5], path, st.st_size))
    files.sort(reverse=True)
    return files


def _read(key):
    """The parsed file (or None if unreadable); remembers which save format it is."""
    try:
        with open(key[0]) as f:
            data = json.load(f)
        version = data.get("version")
    except (OSError, ValueError, AttributeError):
        data, version = None, "unreadable"
    if len(_versions) > 5000:
        _versions.clear()
    _versions[key] = version
    return data


def list_games(limit=60, owner=""):
    """The newest `limit` games this version can open. Unreadable files are skipped, never fatal."""
    out = []
    for mtime, gid, path, size in _files(owner):
        if len(out) >= limit:
            break
        key = (path, mtime, size)
        if _versions.get(key, READS[-1]) not in READS:
            continue  # known to be another format: no need to read it again
        data = _read(key)
        if data is not None and data.get("version") in READS:
            out.append(_summary(gid, data))
    return out


def other_versions(owner=""):
    """How many saved games here were written in another save format: they are kept on
    disk but left out of the list, and the player should hear about them."""
    n = 0
    for mtime, gid, path, size in _files(owner):
        key = (path, mtime, size)
        if key not in _versions:
            _read(key)
        n += isinstance(_versions[key], int) and _versions[key] not in READS
    return n


def prune(keep=KEEP, owner=""):
    """Drop the oldest games beyond `keep` (finished ones before unfinished)."""
    games = list_games(limit=10**6, owner=owner)
    extra = len(games) - keep
    if extra <= 0:
        return 0
    order = sorted(games, key=lambda g: (not g["finished"], g["updated"] or 0))
    for g in order[:extra]:
        delete(g["id"], owner)
    return extra


# ------------------------------------------------------------------ statistics
def review_summary(reviews, seat):
    """Accuracy of one player's reviewed decisions, overall and by kind of decision."""
    revs = [r for r in reviews if r.get("seat") == seat and not r.get("forced")]
    if not revs:
        return None
    groups = {}
    for r in revs:
        g = groups.setdefault(PHASE_GROUPS.get(r.get("kind") or r.get("phase"), "other"), [0, 0.0, 0])
        g[0] += 1
        g[1] += r["delta"]
        g[2] += r["delta"] < 0.2
    return {
        "decisions": len(revs),
        "accuracy": 100.0 * sum(1 for r in revs if r["delta"] < 0.2) / len(revs),
        "lost": sum(r["delta"] for r in revs),
        "groups": {k: {"n": n, "lost": round(lost, 3), "good": good} for k, (n, lost, good) in groups.items()},
    }


def stats(limit=200, owner=""):
    """Coach statistics across finished solo games, oldest first: one row per game,
    plus totals by kind of decision (where the points go)."""
    rows, groups = [], {}
    won = 0
    for g in reversed(list_games(limit, owner)):
        coach, res = g.get("coach"), g.get("result")
        if not g["finished"] or g["mode"] != "solo" or not res:
            continue
        me = res.get("human")
        row = {
            "id": g["id"],
            "when": g["updated"],
            "won": res.get("winner") == me,
            "fame": (res.get("fame") or [None])[me] if me is not None else None,
            "rounds": res.get("rounds"),
            "level": next((p["level"] for p in g["players"] if p["kind"] == "bot"), None),
            "players": len(g["players"]),
            "accuracy": coach and coach["accuracy"],
            "lost": coach and coach["lost"],
            "decisions": coach and coach["decisions"],
        }
        rows.append(row)
        won += row["won"]
        for k, v in ((coach or {}).get("groups") or {}).items():
            t = groups.setdefault(k, {"n": 0, "lost": 0.0, "good": 0})
            t["n"] += v["n"]
            t["lost"] += v["lost"]
            t["good"] += v["good"]
    for t in groups.values():
        t["per"] = t["lost"] / t["n"] if t["n"] else 0.0
        t["accuracy"] = 100.0 * t["good"] / t["n"] if t["n"] else None
    return {"games": rows, "won": won, "groups": groups}
