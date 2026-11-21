import importlib.util
import io
import json
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path
from urllib.error import HTTPError
from unittest import mock
from contextlib import redirect_stderr, redirect_stdout
from zoneinfo import ZoneInfo


SCRIPT = Path(__file__).with_name("seed-sharing-demo.py")
SPEC = importlib.util.spec_from_file_location("seed_sharing_demo", SCRIPT)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError("Could not load seed-sharing-demo.py")
seeder = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(seeder)


class PlannerTests(unittest.TestCase):
    def plan(self, anchor, start_day=1, zone="America/Costa_Rica"):
        return seeder.plan_demo(
            anchor,
            zone,
            start_day,
            "ghost-demo-a@example.test",
            "ghost-demo-b@example.test",
        )

    def test_midmonth_counts_authors_and_exact_amount_strings(self):
        plan = self.plan(datetime(2026, 11, 17, 18, tzinfo=timezone.utc))
        shared = [item for item in plan if item["scope"] == "shared"]
        private = [item for item in plan if item["scope"] == "private"]
        self.assertEqual(len(plan), 18)
        self.assertEqual(len(shared), 8)
        self.assertEqual(len(private), 10)
        for author in ("A", "B"):
            authored = [item for item in shared if item["actor"] == author]
            self.assertEqual(len(authored), 4)
            self.assertEqual(
                {item["period"] for item in authored},
                {"previous", "current"},
            )
            self.assertEqual(
                [len([item for item in authored if item["period"] == period]) for period in ("previous", "current")],
                [2, 2],
            )
            owned = [item for item in private if item["actor"] == author]
            self.assertEqual(len(owned), 5)
            self.assertEqual(
                [len([item for item in owned if item["period"] == period]) for period in ("previous", "current")],
                [3, 2],
            )
        self.assertTrue(all(isinstance(item["amount"], str) for item in plan))
        self.assertTrue(all(
            item["amount"] in {
                "3250.00", "1275.50", "890.00", "4125.25",
                "2150.00", "640.75", "525.00", "2300.00",
                "4500.00", "275.25", "1675.00", "850.00", "380.50",
                "3200.00", "735.00", "1250.75", "1450.00", "675.00",
            }
            for item in plan
        ))
        self.assertTrue(all("DEMO" in item["description"] for item in plan))
        self.assertEqual(len({item["idempotency_key"] for item in plan}), 18)

    def test_non_calendar_month_start_and_year_rollover(self):
        anchor = datetime(2026, 1, 16, 18, tzinfo=timezone.utc)
        for day in (15, 28):
            with self.subTest(month_start_day=day):
                plan = self.plan(anchor, day)
                self.assertEqual(len(plan), 18)
                previous = [item for item in plan if item["period"] == "previous"]
                start = datetime(2025, 12, 15, tzinfo=ZoneInfo("America/Costa_Rica")).date()
                end = datetime(2026, 1, 15, tzinfo=ZoneInfo("America/Costa_Rica")).date()
                if day == 28:
                    start = datetime(2025, 11, 28, tzinfo=ZoneInfo("America/Costa_Rica")).date()
                    end = datetime(2025, 12, 28, tzinfo=ZoneInfo("America/Costa_Rica")).date()
                self.assertTrue(all(
                    start <= datetime.fromisoformat(item["occurred_at"]).astimezone(
                        ZoneInfo("America/Costa_Rica")
                    ).date() < end
                    for item in previous
                ))

    def test_dst_plan_keeps_explicit_aware_instants(self):
        plan = self.plan(
            datetime(2026, 11, 2, 18, tzinfo=timezone.utc),
            1,
            "America/New_York",
        )
        self.assertTrue(all(
            datetime.fromisoformat(item["occurred_at"]).utcoffset() is not None
            for item in plan
        ))

    def test_previous_period_empty_at_day_31_fails_without_fallback(self):
        with self.assertRaisesRegex(seeder.PlanError, "previous financial period"):
            self.plan(datetime(2026, 5, 31, 6, tzinfo=timezone.utc))

    def test_current_period_empty_at_exact_boundary_fails(self):
        with self.assertRaisesRegex(seeder.PlanError, "current financial period"):
            self.plan(datetime(2026, 11, 1, 6, tzinfo=timezone.utc))

    def test_each_local_entry_is_not_future_and_inside_last_30_days(self):
        anchor = datetime(2026, 11, 17, 18, tzinfo=timezone.utc)
        lower = anchor.timestamp() - 30 * 24 * 60 * 60
        for item in self.plan(anchor):
            instant = datetime.fromisoformat(item["occurred_at"]).astimezone(timezone.utc)
            self.assertLessEqual(instant.timestamp(), anchor.timestamp())
            self.assertGreaterEqual(instant.timestamp(), lower)


class SafetyTests(unittest.TestCase):
    def test_only_pinned_local_origin_is_accepted(self):
        self.assertEqual(
            seeder.validate_base_url(seeder.DEFAULT_BASE_URL),
            seeder.DEFAULT_BASE_URL,
        )
        for url in (
            "http://coincraft-local.home.arpa",
            "https://example.com",
            "https://coincraft-local.home.arpa.attacker.test",
            "https://user:pass@" + "coincraft-local.home.arpa",
            "https://coincraft-local.home.arpa:bad",
        ):
            with self.subTest(url=url), self.assertRaises(seeder.SeederError):
                seeder.validate_base_url(url)

    def test_state_resume_reuses_plan_and_does_not_replace_state(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "state"
            anchor = datetime(2026, 11, 17, 18, tzinfo=timezone.utc)
            first = seeder.load_or_create_state(root, seeder.DEFAULT_BASE_URL, anchor)
            before = (root / "state.json").read_bytes()
            second = seeder.load_or_create_state(root, seeder.DEFAULT_BASE_URL, anchor)
            self.assertEqual(first["run_id"], second["run_id"])
            self.assertEqual(first["users"], second["users"])
            self.assertEqual(first["plan"], second["plan"])
            self.assertEqual(first["account_keys"], second["account_keys"])
            self.assertEqual(first["plan"][0]["idempotency_key"], second["plan"][0]["idempotency_key"])
            self.assertEqual((root / "state.json").read_bytes(), before)
            self.assertEqual((root / "credentials.txt").stat().st_mode & 0o777, 0o600)
            self.assertEqual(root.stat().st_mode & 0o777, 0o700)

    def test_resume_rejects_out_of_scope_resource_ids(self):
        with tempfile.TemporaryDirectory() as temp:
            state = seeder.load_or_create_state(
                Path(temp) / "state",
                seeder.DEFAULT_BASE_URL,
                datetime(2026, 11, 17, 18, tzinfo=timezone.utc),
            )
            state["accounts"]["private_A"] = "../../operator-account"
            with self.assertRaises(seeder.SeederError):
                seeder._validate_state(state, seeder.DEFAULT_BASE_URL)

    def test_plan_is_routed_through_each_demo_user_not_inviter(self):
        a = object()
        b = object()
        clients = {"A": a, "B": b, "admin": object()}
        for item in self.plan_for_routing():
            self.assertIs(seeder.client_for_actor(clients, item["actor"]), clients[item["actor"]])
        admin = seeder.ApiClient(seeder.DEFAULT_BASE_URL, "admin")
        with self.assertRaises(seeder.SeederError):
            admin.request("POST", "/entries", {"description": "must not route"})

    def plan_for_routing(self):
        return seeder.plan_demo(
            datetime(2026, 11, 17, 18, tzinfo=timezone.utc),
            "America/Costa_Rica",
            1,
            "ghost-demo-a@example.test",
            "ghost-demo-b@example.test",
        )

    def test_dry_run_never_constructs_http_client_or_mutates(self):
        with tempfile.TemporaryDirectory() as temp:
            with mock.patch.object(seeder, "ApiClient") as client:
                status = seeder.main(["--state-dir", temp])
            self.assertEqual(status, 0)
            client.assert_not_called()
            self.assertEqual(list(Path(temp).iterdir()), [])

    def test_api_errors_never_echo_body_or_credentials(self):
        secret = "private-password-marker"
        error = seeder.ApiError(500, {"message": secret, "token": secret})
        self.assertNotIn(secret, str(error))
        self.assertNotIn(secret, error.safe_message)
        client = seeder.ApiClient(seeder.DEFAULT_BASE_URL, "demo")
        client.opener = mock.Mock()
        client.opener.open.side_effect = HTTPError(
            "https://coincraft-local.home.arpa/api/me",
            500,
            "failure",
            {},
            io.BytesIO(secret.encode()),
        )
        stdout, stderr = io.StringIO(), io.StringIO()
        with redirect_stdout(stdout), redirect_stderr(stderr):
            with self.assertRaises(seeder.ApiError) as raised:
                client.request("GET", "/me")
        self.assertNotIn(secret, stdout.getvalue() + stderr.getvalue() + str(raised.exception))


if __name__ == "__main__":
    unittest.main()
