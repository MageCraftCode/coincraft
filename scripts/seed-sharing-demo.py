#!/usr/bin/env python3
"""Seed and verify a small, isolated CoinCraft account-sharing demo."""

from __future__ import annotations

import argparse
import contextlib
import fcntl
import getpass
import json
import os
import re
import secrets
import stat
import sys
import tempfile
import http.cookiejar
import urllib.error
import urllib.parse
import urllib.request
from datetime import date, datetime, time, timedelta, timezone
from pathlib import Path
from typing import Any
from uuid import UUID
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError


DEFAULT_BASE_URL = "https://coincraft-local.home.arpa"
DEFAULT_TIMEZONE = "America/Costa_Rica"
DEFAULT_MONTH_START_DAY = 1
STATE_VERSION = 1
DEFAULT_STATE_DIR = Path(__file__).resolve().parent.parent / ".hermes/offline-read/sharing-demo"


class SeederError(Exception):
    """An error safe to show in a terminal."""


class PlanError(SeederError):
    pass


class ApiError(SeederError):
    def __init__(self, status: int, body: Any = None):
        self.status = status
        self.safe_message = f"CoinCraft API returned HTTP {status}."
        super().__init__(self.safe_message)


def validate_base_url(value: str) -> str:
    try:
        parsed = urllib.parse.urlsplit(value)
        port = parsed.port
    except ValueError:
        raise SeederError(f"Only the pinned local HTTPS origin {DEFAULT_BASE_URL} is allowed.") from None
    if (
        parsed.scheme != "https"
        or parsed.hostname != "coincraft-local.home.arpa"
        or port not in (None, 443)
        or parsed.username is not None
        or parsed.password is not None
        or parsed.path not in ("", "/")
        or parsed.query
        or parsed.fragment
    ):
        raise SeederError(
            f"Only the pinned local HTTPS origin {DEFAULT_BASE_URL} is allowed."
        )
    return DEFAULT_BASE_URL


def _month_shift(year: int, month: int, delta: int) -> tuple[int, int]:
    index = year * 12 + month - 1 + delta
    return index // 12, index % 12 + 1


def _financial_window(
    anchor: datetime, tz: ZoneInfo, month_start_day: int
) -> tuple[datetime, datetime, datetime]:
    local_anchor = anchor.astimezone(tz)
    local_date = local_anchor.date()
    if local_date.day >= month_start_day:
        cy, cm = local_date.year, local_date.month
    else:
        cy, cm = _month_shift(local_date.year, local_date.month, -1)
    py, pm = _month_shift(cy, cm, -1)
    current_day = date(cy, cm, month_start_day)
    previous_day = date(py, pm, month_start_day)
    following_y, following_m = _month_shift(cy, cm, 1)
    following_day = date(following_y, following_m, month_start_day)

    def midnight(day: date) -> datetime:
        return datetime.combine(day, time.min, tzinfo=tz).astimezone(timezone.utc)

    return midnight(previous_day), midnight(current_day), midnight(following_day)


def _selected_times(
    start: datetime,
    end: datetime,
    cutoff: datetime,
    anchor: datetime,
    count: int,
    period_name: str,
) -> list[datetime]:
    low = max(start, cutoff)
    high = min(end, anchor)
    if high <= low:
        raise PlanError(
            f"No time remains in the {period_name} financial period within the "
            "preceding 30 days and at or before the anchor. Start a new demo later; "
            "the requested date range was not changed."
        )
    width = high - low
    if width.total_seconds() < count:
        raise PlanError(
            f"The intersection with the {period_name} financial period is too short "
            "to place all requested entries."
        )
    return [low + width * (index + 1) / (count + 1) for index in range(count)]


def plan_demo(
    anchor: datetime,
    timezone_name: str,
    month_start_day: int,
    email_a: str,
    email_b: str,
) -> list[dict[str, str]]:
    if anchor.tzinfo is None or anchor.utcoffset() is None:
        raise PlanError("The planner requires an aware anchor datetime.")
    if not 1 <= month_start_day <= 28:
        raise PlanError("Saved month_start_day must be between 1 and 28.")
    if email_a == email_b:
        raise PlanError("The two demo users must have distinct emails.")
    try:
        tz = ZoneInfo(timezone_name)
    except (ZoneInfoNotFoundError, ValueError):
        raise PlanError("The saved profile timezone is not available.") from None

    anchor_utc = anchor.astimezone(timezone.utc)
    previous_start, current_start, following_start = _financial_window(
        anchor_utc, tz, month_start_day
    )
    cutoff = anchor_utc - timedelta(days=30)
    amounts = {
        ("A", "shared", "previous"): ["3250.00", "1275.50"],
        ("A", "shared", "current"): ["890.00", "4125.25"],
        ("B", "shared", "previous"): ["2150.00", "640.75"],
        ("B", "shared", "current"): ["525.00", "2300.00"],
        ("A", "private", "previous"): ["4500.00", "275.25", "1675.00"],
        ("A", "private", "current"): ["850.00", "380.50"],
        ("B", "private", "previous"): ["3200.00", "735.00", "1250.75"],
        ("B", "private", "current"): ["1450.00", "675.00"],
    }
    descriptions = {
        ("shared", "previous"): ("fictional cafe", "fictional market"),
        ("shared", "current"): ("fictional bookstore", "fictional bakery"),
        ("private", "previous"): (
            "fictional utility",
            "fictional lunch",
            "fictional pharmacy",
        ),
        ("private", "current"): ("fictional transit", "fictional garden shop"),
    }
    result: list[dict[str, str]] = []
    for actor in ("A", "B"):
        for scope in ("shared", "private"):
            for period in ("previous", "current"):
                count = len(amounts[(actor, scope, period)])
                points = _selected_times(
                    previous_start if period == "previous" else current_start,
                    current_start if period == "previous" else anchor_utc,
                    cutoff,
                    anchor_utc,
                    count,
                    period,
                )
                for index, (instant, amount, description) in enumerate(
                    zip(points, amounts[(actor, scope, period)], descriptions[(scope, period)])
                ):
                    result.append(
                        {
                            "actor": actor,
                            "scope": scope,
                            "period": period,
                            "amount": amount,
                            "occurred_at": instant.isoformat(timespec="microseconds").replace(
                                "+00:00", "Z"
                            ),
                            "description": (
                                f"DEMO {scope.title()} {actor} {description}"
                            ),
                            "idempotency_key": secrets.token_urlsafe(24),
                        }
                    )
    if len(result) != 18:
        raise PlanError("The demo plan did not contain exactly 18 entries.")
    return result


def client_for_actor(clients: dict[str, "ApiClient"], actor: str) -> "ApiClient":
    if actor not in ("A", "B"):
        raise SeederError("A financial write must be assigned to demo user A or B.")
    return clients[actor]


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


class ApiClient:
    def __init__(self, base_url: str, role: str):
        self.base_url = validate_base_url(base_url)
        if role not in ("admin", "demo"):
            raise SeederError("Invalid API client role.")
        self.role = role
        self.cookies = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(
            _NoRedirect(), urllib.request.HTTPCookieProcessor(self.cookies)
        )

    def _allowed(self, method: str, path: str) -> bool:
        route = path.partition("?")[0]
        if self.role == "admin":
            return (method, route) in {
                ("POST", "/auth/login"),
                ("GET", "/me"),
                ("POST", "/admin/invites"),
            }
        return (
            (method, route)
            in {
                ("POST", "/auth/login"),
                ("POST", "/auth/accept-invite"),
                ("GET", "/me"),
                ("PATCH", "/me"),
                ("GET", "/accounts"),
                ("POST", "/accounts"),
                ("GET", "/entries"),
                ("POST", "/entries"),
            }
            or (
                method in ("GET", "PUT")
                and re.fullmatch(r"/accounts/[0-9a-fA-F-]{36}/shares", route) is not None
            )
        )

    def request(
        self, method: str, path: str, body: dict[str, Any] | None = None
    ) -> Any:
        method = method.upper()
        if not path.startswith("/") or path.startswith("//") or not self._allowed(method, path):
            raise SeederError("The API client refused an out-of-scope request.")
        headers = {"Accept": "application/json", "Origin": self.base_url}
        data = None
        if body is not None:
            data = json.dumps(body, separators=(",", ":")).encode("utf-8")
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(
            f"{self.base_url}/api{path}", data=data, headers=headers, method=method
        )
        try:
            with self.opener.open(request, timeout=20) as response:
                response_data = response.read()
                if not response_data:
                    return None
                try:
                    return json.loads(response_data)
                except (UnicodeDecodeError, json.JSONDecodeError):
                    raise SeederError("CoinCraft returned an unreadable API response.") from None
        except urllib.error.HTTPError as error:
            raise ApiError(error.code) from None
        except (urllib.error.URLError, TimeoutError, OSError):
            raise SeederError("Could not reach the pinned local CoinCraft origin.") from None


def _safe_components(path: Path) -> Path:
    absolute = Path(os.path.abspath(path))
    current = Path(absolute.anchor)
    for component in absolute.parts[1:]:
        current = current / component
        try:
            current.lstat()
        except FileNotFoundError:
            continue
        if current.is_symlink():
            raise SeederError("State and credential paths must not contain symlinks.")
    return absolute


def _ensure_state_dir(path: Path) -> Path:
    root = _safe_components(path)
    try:
        root.mkdir(parents=True, mode=0o700, exist_ok=True)
    except OSError:
        raise SeederError("Could not create the private state directory.") from None
    _safe_components(root)
    if not root.is_dir() or stat.S_IMODE(root.stat().st_mode) != 0o700:
        raise SeederError("The state directory must be a real directory with mode 700.")
    return root


def _read_private_file(path: Path) -> bytes:
    _safe_components(path)
    try:
        fd = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
    except OSError:
        raise SeederError("A required private state file is missing or unsafe.") from None
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or stat.S_IMODE(info.st_mode) != 0o600:
            raise SeederError("Private files must be regular files with mode 600.")
        with os.fdopen(fd, "rb", closefd=False) as handle:
            return handle.read()
    finally:
        os.close(fd)


def _create_private_file(path: Path, data: bytes) -> None:
    _safe_components(path)
    try:
        fd = os.open(
            path,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0),
            0o600,
        )
    except FileExistsError:
        raise SeederError("Refusing to overwrite an existing private file.") from None
    except OSError:
        raise SeederError("Could not create a private state file.") from None
    try:
        with os.fdopen(fd, "wb", closefd=False) as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
    finally:
        os.close(fd)


def _atomic_state_write(path: Path, data: bytes) -> None:
    _safe_components(path)
    if path.exists():
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or stat.S_IMODE(info.st_mode) != 0o600:
            raise SeederError("Refusing to replace an unsafe state file.")
    fd, temp_name = tempfile.mkstemp(prefix=".state-", dir=path.parent)
    temp = Path(temp_name)
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "wb", closefd=False) as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.close(fd)
        os.replace(temp, path)
    except OSError:
        with contextlib.suppress(FileNotFoundError):
            temp.unlink()
        raise SeederError("Could not atomically update private state.") from None


@contextlib.contextmanager
def state_lock(path: Path):
    root = _ensure_state_dir(path)
    lock_path = root / ".lock"
    _safe_components(lock_path)
    try:
        fd = os.open(
            lock_path,
            os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0),
            0o600,
        )
    except OSError:
        raise SeederError("Could not open the private state lock.") from None
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or stat.S_IMODE(info.st_mode) != 0o600:
            raise SeederError("The state lock must be a regular file with mode 600.")
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SeederError("Another seeder process already holds this state lock.") from None
        yield root
    finally:
        os.close(fd)


def _credentials_text(state: dict[str, Any]) -> bytes:
    lines = [
        "CoinCraft fictitious sharing demo credentials",
        f"User A email: {state['users']['A']['email']}",
        f"User A password: {state['users']['A']['password']}",
        f"User B email: {state['users']['B']['email']}",
        f"User B password: {state['users']['B']['password']}",
        "",
    ]
    return "\n".join(lines).encode("utf-8")


def _validate_state(state: Any, origin: str) -> dict[str, Any]:
    if (
        not isinstance(state, dict)
        or state.get("version") != STATE_VERSION
        or state.get("origin") != origin
        or state.get("timezone") != DEFAULT_TIMEZONE
        or state.get("month_start_day") != DEFAULT_MONTH_START_DAY
        or not isinstance(state.get("users"), dict)
        or set(state["users"]) != {"A", "B"}
        or not isinstance(state.get("plan"), list)
        or len(state["plan"]) != 18
        or not isinstance(state.get("account_keys"), dict)
        or set(state["account_keys"]) != {"shared", "private_A", "private_B"}
        or not isinstance(state.get("accounts"), dict)
        or set(state["accounts"]) != {"shared", "private_A", "private_B"}
        or not isinstance(state.get("entry_ids"), dict)
    ):
        raise SeederError("State does not match this origin or the expected demo scope.")
    try:
        anchor = datetime.fromisoformat(state["anchor_now"].replace("Z", "+00:00"))
        if anchor.tzinfo is None or anchor.utcoffset() is None:
            raise ValueError
        if re.fullmatch(r"[0-9a-f]{32}", state["run_id"]) is None:
            raise ValueError
        for actor in ("A", "B"):
            user = state["users"][actor]
            if (
                user["email"] != f"ghost-sharing-demo-{state['run_id']}-{actor.lower()}@example.test"
                or not isinstance(user["password"], str)
                or len(user["password"]) < 40
                or not isinstance(user["profile_configured"], bool)
                or (
                    user["id"] is not None
                    and (
                        not isinstance(user["id"], str)
                        or str(UUID(user["id"])) != user["id"]
                    )
                )
            ):
                raise ValueError
        account_ids: set[str] = set()
        for key in ("shared", "private_A", "private_B"):
            if not isinstance(state["account_keys"][key], str) or len(state["account_keys"][key]) < 20:
                raise ValueError
            account_id = state["accounts"][key]
            if account_id is not None:
                if not isinstance(account_id, str) or str(UUID(account_id)) != account_id:
                    raise ValueError
                account_ids.add(account_id)
        if len(account_ids) != sum(value is not None for value in state["accounts"].values()):
            raise ValueError
        expected = plan_demo(
            anchor,
            state["timezone"],
            state["month_start_day"],
            state["users"]["A"]["email"],
            state["users"]["B"]["email"],
        )
        key_set: set[str] = set()
        for saved, wanted in zip(state["plan"], expected):
            if not isinstance(saved, dict):
                raise ValueError
            key = saved.get("idempotency_key")
            if not isinstance(key, str) or len(key) < 20 or key in key_set:
                raise ValueError
            key_set.add(key)
            if {k: v for k, v in saved.items() if k != "idempotency_key"} != {
                k: v for k, v in wanted.items() if k != "idempotency_key"
            }:
                raise ValueError
        if not set(state["entry_ids"]).issubset(key_set) or any(
            not isinstance(value, str) or str(UUID(value)) != value
            for value in state["entry_ids"].values()
        ):
            raise ValueError
        if len(set(state["entry_ids"].values())) != len(state["entry_ids"]):
            raise ValueError
    except (KeyError, TypeError, ValueError):
        raise SeederError("The private state file is incomplete or malformed.") from None
    return state


def load_or_create_state(
    state_dir: Path, origin: str, anchor: datetime
) -> dict[str, Any]:
    root = _ensure_state_dir(state_dir)
    state_path = root / "state.json"
    credentials_path = root / "credentials.txt"
    if state_path.exists() or state_path.is_symlink():
        try:
            state = json.loads(_read_private_file(state_path))
        except (UnicodeDecodeError, json.JSONDecodeError):
            raise SeederError("The private state file is unreadable.") from None
        state = _validate_state(state, origin)
        expected = _credentials_text(state)
        if credentials_path.exists() or credentials_path.is_symlink():
            if _read_private_file(credentials_path) != expected:
                raise SeederError("The credential file does not match this demo state.")
        else:
            _create_private_file(credentials_path, expected)
        return state

    if credentials_path.exists() or credentials_path.is_symlink():
        raise SeederError("Credentials exist without matching state; refusing to overwrite.")
    known = {".lock"}
    if any(item.name not in known for item in root.iterdir()):
        raise SeederError("The state directory is not empty; refusing to overwrite files.")
    run_id = secrets.token_hex(16)
    users = {
        actor: {
            "email": f"ghost-sharing-demo-{run_id}-{actor.lower()}@example.test",
            "password": secrets.token_urlsafe(32),
            "id": None,
            "profile_configured": False,
        }
        for actor in ("A", "B")
    }
    plan = plan_demo(
        anchor,
        DEFAULT_TIMEZONE,
        DEFAULT_MONTH_START_DAY,
        users["A"]["email"],
        users["B"]["email"],
    )
    state = {
        "version": STATE_VERSION,
        "origin": origin,
        "timezone": DEFAULT_TIMEZONE,
        "month_start_day": DEFAULT_MONTH_START_DAY,
        "anchor_now": anchor.astimezone(timezone.utc).isoformat(timespec="microseconds").replace(
            "+00:00", "Z"
        ),
        "run_id": run_id,
        "users": users,
        "account_keys": {
            "shared": secrets.token_urlsafe(24),
            "private_A": secrets.token_urlsafe(24),
            "private_B": secrets.token_urlsafe(24),
        },
        "accounts": {"shared": None, "private_A": None, "private_B": None},
        "plan": plan,
        "entry_ids": {},
    }
    _create_private_file(
        state_path, json.dumps(state, sort_keys=True, indent=2).encode("utf-8") + b"\n"
    )
    _create_private_file(credentials_path, _credentials_text(state))
    return state


def save_state(root: Path, state: dict[str, Any]) -> None:
    _atomic_state_write(
        root / "state.json",
        json.dumps(state, sort_keys=True, indent=2).encode("utf-8") + b"\n",
    )


def _read_operator_secret(path: str) -> str:
    raw = _read_private_file(Path(path))
    try:
        value = raw.decode("utf-8").rstrip("\r\n")
    except UnicodeDecodeError:
        raise SeederError("An admin credential file is not valid UTF-8.") from None
    if not value:
        raise SeederError("An admin credential file is empty.")
    return value


def _admin_credentials(args: argparse.Namespace) -> tuple[str, str]:
    if args.admin_email_file:
        email = _read_operator_secret(args.admin_email_file)
    elif args.admin_email:
        email = args.admin_email
    elif sys.stdin.isatty():
        email = input("Inviter admin email: ").strip()
    else:
        raise SeederError("Supply the inviter with --admin-email-file.")

    if args.admin_password_file:
        password = _read_operator_secret(args.admin_password_file)
    elif sys.stdin.isatty():
        password = getpass.getpass("Inviter admin password: ")
    else:
        raise SeederError("Supply the inviter password with --admin-password-file.")
    if not email or not password:
        raise SeederError("Inviter credentials must not be empty.")
    return email, password


def _login(client: ApiClient, email: str, password: str) -> dict[str, Any]:
    client.request("POST", "/auth/login", {"email": email, "password": password})
    me = client.request("GET", "/me")
    if not isinstance(me, dict):
        raise SeederError("CoinCraft did not return a user profile.")
    return me


def _ensure_user(
    admin: ApiClient,
    actor: str,
    state: dict[str, Any],
    root: Path,
) -> ApiClient:
    user = state["users"][actor]
    client = ApiClient(state["origin"], "demo")
    try:
        me = _login(client, user["email"], user["password"])
    except ApiError as error:
        if error.status != 401:
            raise
        me = None
    if me is None:
        invite = admin.request("POST", "/admin/invites")
        if not isinstance(invite, dict) or not isinstance(invite.get("token"), str):
            raise SeederError("The inviter did not return a usable invite.")
        try:
            client.request(
                "POST",
                "/auth/accept-invite",
                {
                    "token": invite["token"],
                    "email": user["email"],
                    "password": user["password"],
                    "language": "en",
                },
            )
            me = client.request("GET", "/me")
        except ApiError as error:
            if error.status < 500:
                raise
            me = None
        except SeederError:
            me = None
        if me is None:
            recovery = ApiClient(state["origin"], "demo")
            me = _login(recovery, user["email"], user["password"])
            client = recovery

    if not isinstance(me, dict) or me.get("email") != user["email"] or me.get("is_admin") is not False:
        raise SeederError("A demo login did not resolve to the expected standard user.")
    if user.get("id") and me.get("id") != user["id"]:
        raise SeederError("A demo login resolved to a different user than the saved state.")
    if not user.get("id"):
        user["id"] = me.get("id")
        save_state(root, state)

    expected_profile = {
        "timezone": state["timezone"],
        "month_start_day": state["month_start_day"],
    }
    if user["profile_configured"]:
        if any(me.get(key) != value for key, value in expected_profile.items()):
            raise SeederError("A saved demo profile diverged; it was not overwritten.")
    else:
        if any(me.get(key) != value for key, value in expected_profile.items()):
            me = client.request("PATCH", "/me", expected_profile)
        if any(me.get(key) != value for key, value in expected_profile.items()):
            raise SeederError("The demo profile settings could not be confirmed.")
        user["profile_configured"] = True
        save_state(root, state)
    return client


def _ensure_account(
    client: ApiClient,
    root: Path,
    state: dict[str, Any],
    account_key: str,
    name: str,
) -> str:
    body = {
        "name": name,
        "currency": "CRC",
        "type": "bank",
        "initial_balance": "0",
        "idempotency_key": state["account_keys"][account_key],
    }
    response = client.request("POST", "/accounts", body)
    if not isinstance(response, dict) or not isinstance(response.get("id"), str):
        raise SeederError("CoinCraft did not return a created account.")
    account_id = response["id"]
    previous_id = state["accounts"].get(account_key)
    if previous_id and previous_id != account_id:
        raise SeederError("An idempotent account retry returned a different account.")
    state["accounts"][account_key] = account_id
    save_state(root, state)
    return account_id


def _ensure_share(owner: ApiClient, shared_id: str, email: str) -> None:
    shares = owner.request("GET", f"/accounts/{shared_id}/shares")
    if not isinstance(shares, list):
        raise SeederError("CoinCraft did not return the account shares.")
    matching = [share for share in shares if isinstance(share, dict) and share.get("email") == email]
    if matching:
        if len(shares) != 1 or len(matching) != 1 or matching[0].get("permission") != "edit":
            raise SeederError("The shared account diverged; existing shares were not changed.")
        return
    if shares:
        raise SeederError("The shared account has unexpected shares; none were changed.")
    owner.request("PUT", f"/accounts/{shared_id}/shares", {"email": email, "permission": "edit"})
    after = owner.request("GET", f"/accounts/{shared_id}/shares")
    if (
        not isinstance(after, list)
        or len(after) != 1
        or after[0].get("email") != email
        or after[0].get("permission") != "edit"
    ):
        raise SeederError("The edit share could not be confirmed.")


def _entry_body(state: dict[str, Any], item: dict[str, str]) -> dict[str, Any]:
    if item["scope"] == "shared":
        account_id = state["accounts"]["shared"]
    else:
        account_id = state["accounts"][f"private_{item['actor']}"]
    if not account_id:
        raise SeederError("An entry's account is missing from saved state.")
    return {
        "account_id": account_id,
        "kind": "expense",
        "amount": item["amount"],
        "occurred_at": item["occurred_at"],
        "description": item["description"],
        "idempotency_key": item["idempotency_key"],
    }


def _write_entries(
    clients: dict[str, ApiClient], root: Path, state: dict[str, Any]
) -> None:
    for item in state["plan"]:
        key = item["idempotency_key"]
        response = client_for_actor(clients, item["actor"]).request(
            "POST", "/entries", _entry_body(state, item)
        )
        if not isinstance(response, dict) or not isinstance(response.get("id"), str):
            raise SeederError("CoinCraft did not return a created transaction.")
        known = state["entry_ids"].get(key)
        if known and known != response["id"]:
            raise SeederError("An idempotent transaction retry returned a different ID.")
        state["entry_ids"][key] = response["id"]
        save_state(root, state)


def _instant(value: str) -> datetime:
    try:
        parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        raise SeederError("CoinCraft returned an invalid transaction date.") from None
    if parsed.tzinfo is None or parsed.utcoffset() is None:
        raise SeederError("CoinCraft returned a transaction date without a timezone.")
    return parsed.astimezone(timezone.utc)


def _same_period(
    actual: datetime, anchor: datetime, tz: ZoneInfo, start_day: int, period: str
) -> bool:
    previous_start, current_start, _ = _financial_window(anchor, tz, start_day)
    if period == "previous":
        return previous_start <= actual < current_start
    return current_start <= actual <= anchor


def verify_dataset(state: dict[str, Any]) -> dict[str, Any]:
    expected_ids = state["entry_ids"]
    if (
        len(state["accounts"]) != 3
        or any(not value for value in state["accounts"].values())
        or len(expected_ids) != 18
        or any(not user.get("id") or not user.get("profile_configured") for user in state["users"].values())
    ):
        raise SeederError("The saved demo is incomplete; apply it before verification.")

    anchor = _instant(state["anchor_now"])
    lower_bound = anchor - timedelta(days=30)
    query = urllib.parse.urlencode(
        {
            "from": lower_bound.isoformat(timespec="microseconds").replace("+00:00", "Z"),
            "to": (anchor + timedelta(seconds=1)).isoformat(timespec="microseconds").replace(
                "+00:00", "Z"
            ),
        }
    )
    tz = ZoneInfo(state["timezone"])
    clients: dict[str, ApiClient] = {}
    visible_rows: dict[str, dict[str, Any]] = {}
    result: dict[str, Any] = {
        "origin": state["origin"],
        "anchor_now": state["anchor_now"],
        "timezone": state["timezone"],
        "month_start_day": state["month_start_day"],
        "users": {},
        "accounts": state["accounts"],
        "counts": {},
        "entries": [],
        "shared_dates_utc": [],
    }
    for actor in ("A", "B"):
        user = state["users"][actor]
        client = ApiClient(state["origin"], "demo")
        me = _login(client, user["email"], user["password"])
        if me.get("email") != user["email"] or me.get("is_admin") is not False or me.get("id") != user["id"]:
            raise SeederError(f"Demo user {actor} did not authenticate as the saved standard user.")
        if me.get("timezone") != state["timezone"] or me.get("month_start_day") != state["month_start_day"]:
            raise SeederError(f"Demo user {actor} profile settings do not match the saved plan.")
        clients[actor] = client
        expected_accounts = {
            state["accounts"]["shared"],
            state["accounts"][f"private_{actor}"],
        }
        accounts = client.request("GET", "/accounts")
        if not isinstance(accounts, list) or {row.get("id") for row in accounts} != expected_accounts:
            raise SeederError(f"Demo user {actor} account visibility did not match the plan.")
        expected_account_details = {
            state["accounts"]["shared"]: (
                f"DEMO {state['run_id']} Shared Account",
                "owner" if actor == "A" else "edit",
                True,
            ),
            state["accounts"][f"private_{actor}"]: (
                f"DEMO {state['run_id']} Private {actor} Account",
                "owner",
                False,
            ),
        }
        for account in accounts:
            name, access, shared = expected_account_details[account["id"]]
            if (
                account.get("name") != name
                or account.get("currency") != "CRC"
                or account.get("type") != "bank"
                or account.get("initial_balance") != "0.0000"
                or account.get("access") != access
                or account.get("shared") is not shared
                or account.get("archived") is not False
            ):
                raise SeederError(f"Demo user {actor} account data diverged from the saved plan.")
        rows = client.request("GET", f"/entries?{query}")
        if not isinstance(rows, list):
            raise SeederError("CoinCraft did not return transaction rows.")
        expected_visible = {
            expected_ids[item["idempotency_key"]]
            for item in state["plan"]
            if item["scope"] == "shared" or item["actor"] == actor
        }
        actual_ids = {row.get("id") for row in rows}
        if actual_ids != expected_visible:
            raise SeederError(f"Demo user {actor} transaction visibility did not match the plan.")
        visible_rows[actor] = {row["id"]: row for row in rows}

        other = "B" if actor == "A" else "A"
        private_other = state["accounts"][f"private_{other}"]
        try:
            client.request("GET", f"/entries?account={private_other}&{query}")
        except ApiError as error:
            if error.status not in (403, 404):
                raise SeederError(
                    f"Demo user {actor} cross-private account query was not refused."
                ) from None
        else:
            raise SeederError(f"Demo user {actor} could read the other user's private account.")

        own_private_count = sum(
            row.get("account_id") == state["accounts"][f"private_{actor}"] for row in rows
        )
        shared_count = sum(row.get("account_id") == state["accounts"]["shared"] for row in rows)
        own_shared = sum(
            row.get("account_id") == state["accounts"]["shared"] and row.get("created_by_me") is True
            for row in rows
        )
        counts = {
            "visible_entries": len(rows),
            "shared_entries": shared_count,
            "created_by_me_shared": own_shared,
            "private_entries": own_private_count,
        }
        if counts != {
            "visible_entries": 13,
            "shared_entries": 8,
            "created_by_me_shared": 4,
            "private_entries": 5,
        }:
            raise SeederError(f"Demo user {actor} counts did not match the requested dataset.")
        result["users"][actor] = {"id": me["id"], "email": me["email"]}
        result["counts"][actor] = counts

    for item in state["plan"]:
        entry_id = expected_ids[item["idempotency_key"]]
        row = visible_rows[item["actor"]][entry_id]
        expected_account = (
            state["accounts"]["shared"]
            if item["scope"] == "shared"
            else state["accounts"][f"private_{item['actor']}"]
        )
        actual_time = _instant(row["occurred_at"])
        if (
            row.get("account_id") != expected_account
            or row.get("kind") != "expense"
            or row.get("description") != item["description"]
            or row.get("amount") != f"-{item['amount']}00"
            or row.get("shared") is not (
                item["scope"] == "shared" and item["actor"] == "B"
            )
            or row.get("created_by_me") is not True
            or row.get("planned") is not False
            or not _same_period(
                actual_time, anchor, tz, state["month_start_day"], item["period"]
            )
        ):
            raise SeederError("A transaction diverged from its saved plan.")
        if item["scope"] == "shared":
            if actual_time < lower_bound or actual_time > anchor:
                raise SeederError(
                    "A server-returned shared transaction is outside the anchored preceding 30 days."
                )
            result["shared_dates_utc"].append(row["occurred_at"])
        result["entries"].append(
            {"id": row["id"], "occurred_at": row["occurred_at"]}
        )
        viewers = ("A", "B") if item["scope"] == "shared" else (item["actor"],)
        for viewer in viewers:
            visible = visible_rows[viewer][entry_id]
            if visible.get("created_by_me") is not (viewer == item["actor"]):
                raise SeederError("Transaction authorship did not match the server response.")
            if visible.get("shared") is not (item["scope"] == "shared" and viewer == "B"):
                raise SeederError("Transaction visibility did not match the server response.")

    owner = clients["A"]
    shares = owner.request("GET", f"/accounts/{state['accounts']['shared']}/shares")
    if (
        not isinstance(shares, list)
        or len(shares) != 1
        or shares[0].get("email") != state["users"]["B"]["email"]
        or shares[0].get("permission") != "edit"
        or shares[0].get("user_id") != state["users"]["B"]["id"]
    ):
        raise SeederError("The owner did not read back the expected single edit share.")
    result["counts"]["shared_total"] = 8
    result["share"] = {
        "owner_user_id": state["users"]["A"]["id"],
        "editor_user_id": state["users"]["B"]["id"],
        "permission": "edit",
    }
    result["shared_dates_utc"].sort()
    result["entries"].sort(key=lambda entry: entry["id"])
    return result


def _write_verification(root: Path, state: dict[str, Any], report: dict[str, Any]) -> None:
    path = root / "verification.json"
    data = json.dumps(report, sort_keys=True, indent=2).encode("utf-8") + b"\n"
    if path.exists() or path.is_symlink():
        try:
            existing = json.loads(_read_private_file(path))
        except (UnicodeDecodeError, json.JSONDecodeError):
            raise SeederError("The existing verification file is unreadable.") from None
        if not isinstance(existing, dict) or existing.get("origin") != state["origin"]:
            raise SeederError("Refusing to replace an unrelated verification file.")
        _atomic_state_write(path, data)
    else:
        _create_private_file(path, data)


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--apply", action="store_true", help="create the demo (default is dry run)")
    mode.add_argument("--verify", action="store_true", help="read and verify an existing demo")
    parser.add_argument("--base-url", default=DEFAULT_BASE_URL)
    parser.add_argument("--state-dir", type=Path, default=DEFAULT_STATE_DIR)
    parser.add_argument("--admin-email-file")
    parser.add_argument("--admin-password-file")
    parser.add_argument("--admin-email")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        origin = validate_base_url(args.base_url)
        if args.admin_email_file and args.admin_email:
            raise SeederError("Use either --admin-email-file or --admin-email, not both.")
        if bool(args.admin_email_file) != bool(args.admin_password_file):
            if not (args.admin_email and args.admin_password_file):
                raise SeederError("Admin email and password files must be supplied together.")

        if not args.apply and not args.verify:
            anchor = datetime.now(timezone.utc)
            plan = plan_demo(
                anchor,
                DEFAULT_TIMEZONE,
                DEFAULT_MONTH_START_DAY,
                "demo-a@example.test",
                "demo-b@example.test",
            )
            print(
                "DRY RUN: no state or API writes. "
                f"Planned {len(plan)} entries across 3 accounts and 2 standard users."
            )
            return 0

        with state_lock(args.state_dir) as root:
            if args.verify:
                try:
                    state = json.loads(_read_private_file(root / "state.json"))
                except (UnicodeDecodeError, json.JSONDecodeError):
                    raise SeederError("The private state file is unreadable.") from None
                state = _validate_state(state, origin)
                if _read_private_file(root / "credentials.txt") != _credentials_text(state):
                    raise SeederError("The credential file does not match this demo state.")
                report = verify_dataset(state)
                _write_verification(root, state, report)
                print(json.dumps(report, sort_keys=True, indent=2))
                return 0

            state = load_or_create_state(args.state_dir, origin, datetime.now(timezone.utc))
            admin_email, admin_password = _admin_credentials(args)
            admin = ApiClient(origin, "admin")
            admin_me = _login(admin, admin_email, admin_password)
            if admin_me.get("is_admin") is not True:
                raise SeederError("The inviter session is not an administrator.")

            clients = {
                actor: _ensure_user(admin, actor, state, root)
                for actor in ("A", "B")
            }
            run = state["run_id"]
            shared_id = _ensure_account(
                clients["A"], root, state, "shared", f"DEMO {run} Shared Account"
            )
            _ensure_share(clients["A"], shared_id, state["users"]["B"]["email"])
            for actor in ("A", "B"):
                _ensure_account(
                    clients[actor],
                    root,
                    state,
                    f"private_{actor}",
                    f"DEMO {run} Private {actor} Account",
                )
            _write_entries(clients, root, state)
            report = verify_dataset(state)
            _write_verification(root, state, report)
            print(
                "Applied and read back 2 standard demo users, 3 accounts, and 18 entries. "
                f"A={state['users']['A']['email']} B={state['users']['B']['email']}"
            )
            print(f"Open demo credentials locally: {root / 'credentials.txt'}")
            return 0
    except SeederError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 2
    except OSError:
        print("ERROR: A local state or credential file operation failed.", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
