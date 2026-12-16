"""Synthetic acceptance for Tauri 0e013b2's raw recording layout, not an importer.

No caller-supplied paths or installed profile. Every file and SQLite row is
invented in TemporaryDirectory. The fixture deliberately models legacy write
ordering; it does not start Tauri, run a terminal, or open any production log.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
from dataclasses import dataclass
from datetime import datetime, timezone
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import UUID
import sqlite3
import unittest


PREVIEW_BYTES = 256 * 1024
MAX_LOG_BYTES = 2 * 1024 * 1024
MAX_RECORDS = 256
UTC_NAME = "%Y-%m-%d_%H-%M-%S.log"
# Exact table fields from 0e013b2:src-tauri/src/storage/database.rs.
DDL = """
CREATE TABLE IF NOT EXISTS recordings (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    server_id TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    file_path TEXT NOT NULL,
    sync_status TEXT NOT NULL DEFAULT 'local'
);
"""
READABLE_COLUMNS = frozenset({"id", "session_id", "started_at", "ended_at"})


@dataclass(frozen=True, order=True)
class Slot:
    session_id: str
    basename: str

    @staticmethod
    def from_index(session_id: str, utc_second: int) -> Slot:
        if str(UUID(session_id)) != session_id or type(utc_second) is not int:
            raise ValueError("noncanonical session or UTC time")
        basename = datetime.fromtimestamp(utc_second, timezone.utc).strftime(UTC_NAME)
        return Slot(session_id, basename)

    @staticmethod
    def from_fixture_name(session_id: str, basename: str) -> Slot:
        time = datetime.strptime(basename, UTC_NAME).replace(tzinfo=timezone.utc)
        slot = Slot.from_index(session_id, int(time.timestamp()))
        if slot.basename != basename:
            raise ValueError("noncanonical legacy filename")
        return slot


@dataclass(frozen=True)
class IndexRow:
    id: str
    slot: Slot
    ended_at: int | None


@dataclass(frozen=True)
class Sight:
    slot: Slot
    rows: tuple[IndexRow, ...]
    file_exists: bool

    @property
    def flags(self) -> frozenset[str]:
        result = set()
        if not self.file_exists:
            result.add("missing_file")
        if not self.rows:
            result.add("unindexed_file")
        if len(self.rows) > 1:
            result.add("path_collision")
        if any(row.ended_at is None for row in self.rows):
            result.add("unfinished_row")
        return frozenset(result)


@dataclass(frozen=True)
class Receipt:
    length: int
    digest: str
    prefix: bytes


def compare_metadata_and_files(
    rows: tuple[IndexRow, ...], physical: set[Slot]
) -> tuple[Sight, ...]:
    """One output per canonical physical name; do not resolve or read anything."""
    by_slot: dict[Slot, list[IndexRow]] = defaultdict(list)
    for row in rows:
        by_slot[row.slot].append(row)
    return tuple(
        Sight(slot, tuple(sorted(by_slot[slot], key=lambda row: row.id)), slot in physical)
        for slot in sorted(set(by_slot) | physical)
    )


class DisposableExport:
    def __init__(self, work: Path):
        self.work = work
        self.db = work / "vibeshell.db"
        self.recordings = work / "recordings"
        self.recordings.mkdir()
        # Only keys created by this fixture are eligible for file opening.
        self.generated: set[Slot] = set()
        with self.db.open("xb"):
            pass
        with closing(sqlite3.connect(self.db)) as conn, conn:
            conn.executescript(DDL)

    def insert_row(self, row_id: str, session: str, started_at: int, ended_at: int | None,
                   stored_path: str) -> None:
        with closing(sqlite3.connect(self.db)) as conn, conn:
            conn.execute(
                "INSERT INTO recordings VALUES (?, ?, 'synthetic-server', ?, ?, ?, 'local')",
                (row_id, session, started_at, ended_at, stored_path),
            )

    def fixture_path(self, slot: Slot) -> Path:
        if Slot.from_fixture_name(slot.session_id, slot.basename) != slot:
            raise ValueError("invalid fixture slot")
        return self.recordings / slot.session_id / slot.basename

    def write_fixture_bytes(self, slot: Slot, raw: bytes) -> Path:
        path = self.fixture_path(slot)
        path.parent.mkdir(exist_ok=True)
        # Only for this synthetic reproduction of legacy File::create, which
        # truncates an existing path. Never do this to an exported real log.
        path.write_bytes(raw)
        self.generated.add(slot)
        return path

    def authorise_projection(self, action, table, column, schema, _):
        if action == sqlite3.SQLITE_SELECT:
            return sqlite3.SQLITE_OK
        if action == sqlite3.SQLITE_READ and schema == "main" and table == "recordings":
            if column in READABLE_COLUMNS:
                return sqlite3.SQLITE_OK
        return sqlite3.SQLITE_DENY

    def projected_rows(self) -> tuple[IndexRow, ...]:
        with closing(sqlite3.connect(self.db.as_uri() + "?mode=ro&immutable=1", uri=True)) as conn:
            conn.set_authorizer(self.authorise_projection)
            results = conn.execute(
                "SELECT id, session_id, started_at, ended_at FROM main.recordings LIMIT ?",
                (MAX_RECORDS + 1,),
            ).fetchall()
        if len(results) > MAX_RECORDS:
            raise ValueError("record limit exceeded")
        return tuple(
            IndexRow(row_id, Slot.from_index(session, started_at), ended_at)
            for row_id, session, started_at, ended_at in results
        )

    def fixture_inventory(self) -> set[Slot]:
        slots: set[Slot] = set()
        # Inspect only the private files created by this harness. This is
        # deliberately not a path resolver for a caller-selected export.
        for slot in self.generated:
            p = self.fixture_path(slot)
            if not p.exists():
                continue
            if p.is_symlink() or not p.is_file() or p.stat().st_nlink != 1:
                raise ValueError("unexpected fixture file")
            slots.add(slot)
        return slots

    def full_file_receipt(self, slot: Slot) -> Receipt:
        if slot not in self.fixture_inventory():
            raise ValueError("not a generated fixture file")
        prefix = bytearray()
        hasher = sha256()
        count = 0
        with self.fixture_path(slot).open("rb") as file:
            while block := file.read(min(32 * 1024, MAX_LOG_BYTES + 1 - count)):
                count += len(block)
                if count > MAX_LOG_BYTES:
                    raise ValueError("synthetic log exceeds limit; no digest produced")
                hasher.update(block)
                prefix.extend(block[: max(0, PREVIEW_BYTES - len(prefix))])
        return Receipt(count, hasher.hexdigest(), bytes(prefix))


class LegacyRecordingAcceptance(unittest.TestCase):
    SESSION = "11111111-1111-4111-8111-111111111111"
    START = 1_735_689_600  # 2025-01-01 00:00:00 UTC.

    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.fixture = DisposableExport(Path(temporary.name))

    def slot(self, offset: int) -> Slot:
        return Slot.from_index(self.SESSION, self.START + offset)

    def add(self, label, offset, ended_at, path):
        self.fixture.insert_row(label, self.SESSION, self.START + offset, ended_at, str(path))

    def test_group_rows_before_matching_and_never_open_stored_paths(self):
        d = self.fixture
        outside = d.work / "not-a-recording.sentinel"
        outside.write_bytes(b"SYNTHETIC_OUTSIDE")
        base = self.slot(0)
        destination = d.fixture_path(base)
        self.add("first", 0, self.START, destination)
        d.write_fixture_bytes(base, b"FIRST_RENDER")
        self.add("second", 0, None, destination)
        d.write_fixture_bytes(base, b"SECOND_RENDER")
        self.add("metadata-without-file", 1, None, outside.resolve())
        orphan = self.slot(2)
        d.write_fixture_bytes(orphan, b"RAW_WITHOUT_INDEX")
        finished = self.slot(3)
        self.add("different-stored-path", 3, self.START + 3, outside.resolve())
        d.write_fixture_bytes(finished, b"CANONICAL_FILE_BYTES")

        before = {p.relative_to(d.work): sha256(p.read_bytes()).hexdigest()
                  for p in d.work.rglob("*") if p.is_file()}
        with closing(sqlite3.connect(d.db.as_uri() + "?mode=ro&immutable=1", uri=True)) as conn:
            conn.set_authorizer(d.authorise_projection)
            with self.assertRaises(sqlite3.DatabaseError):
                conn.execute("SELECT file_path FROM recordings").fetchall()
        rows = d.projected_rows()
        file_slots = d.fixture_inventory()
        inventory = {s.slot: s for s in compare_metadata_and_files(rows, file_slots)}
        self.assertEqual(len(rows), 4)
        self.assertEqual(len(file_slots), 3)
        self.assertEqual(len(inventory), 4)
        self.assertEqual(inventory[base].flags, {"path_collision", "unfinished_row"})
        self.assertEqual([r.id for r in inventory[base].rows], ["first", "second"])
        self.assertEqual(d.full_file_receipt(base).digest, sha256(b"SECOND_RENDER").hexdigest())
        self.assertEqual(inventory[self.slot(1)].flags, {"missing_file", "unfinished_row"})
        with self.assertRaises(ValueError):
            d.full_file_receipt(self.slot(1))
        self.assertEqual(inventory[orphan].flags, {"unindexed_file"})
        self.assertEqual(inventory[finished].flags, set())
        self.assertEqual(d.full_file_receipt(finished).prefix, b"CANONICAL_FILE_BYTES")
        self.assertEqual(before, {p.relative_to(d.work): sha256(p.read_bytes()).hexdigest()
                                  for p in d.work.rglob("*") if p.is_file()})

    def test_equal_preview_prefixes_do_not_equal_full_file_hashes(self):
        # Even a reader that consumes the 256 KiB preview + overflow byte
        # sees the same prefix. The digest must include the last byte.
        common = b"x" * (PREVIEW_BYTES + 1)
        left = common + b"A"
        right = common + b"B"
        self.fixture.write_fixture_bytes(self.slot(0), left)
        self.fixture.write_fixture_bytes(self.slot(1), right)
        l = self.fixture.full_file_receipt(self.slot(0))
        r = self.fixture.full_file_receipt(self.slot(1))
        self.assertEqual(l.length, r.length)
        self.assertEqual(l.prefix, r.prefix)
        self.assertEqual(l.prefix, common[:PREVIEW_BYTES])
        self.assertEqual(left[: PREVIEW_BYTES + 1], right[: PREVIEW_BYTES + 1])
        self.assertNotEqual(l.digest, r.digest)
        self.assertEqual(l.digest, "affe93427fa594f9d0f44595ca6578d33c148855b0623a44f851f54e136eba19")
        self.assertEqual(r.digest, "4afbc075a552f1511ec711edaf15b28d62fb95c7167006c8ff6581b34ba099d4")
        self.assertEqual(l.digest, sha256(left).hexdigest())
        self.assertEqual(r.digest, sha256(right).hexdigest())

    def test_full_hash_boundary_has_no_partial_digest(self):
        data = b"x" * MAX_LOG_BYTES
        self.fixture.write_fixture_bytes(self.slot(0), data)
        accepted = self.fixture.full_file_receipt(self.slot(0))
        self.assertEqual((accepted.length, accepted.digest), (len(data), sha256(data).hexdigest()))
        self.fixture.write_fixture_bytes(self.slot(1), data + b"x")
        with self.assertRaises(ValueError):
            self.fixture.full_file_receipt(self.slot(1))

    def test_only_the_exact_legacy_key_can_match(self):
        self.assertEqual(self.slot(0).basename, "2025-01-01_00-00-00.log")
        for name in ("../2025-01-01_00-00-00.log", "2025-1-1_00-00-00.log",
                     "2025-02-29_00-00-00.log", "2025-01-01_00-00-00.LOG",
                     "2025-01-01_00-00-00_11111111-1111-4111-8111-111111111111.log"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                Slot.from_fixture_name(self.SESSION, name)
        with self.assertRaises(ValueError):
            Slot.from_index(self.SESSION.replace("-", ""), self.START)

    def test_collision_flags_are_independent_of_end_marker_and_file_presence(self):
        p, q = self.slot(0), self.slot(1)
        rows = (IndexRow("old", p, self.START), IndexRow("new", p, self.START),
                IndexRow("missing-ended", q, self.START + 1), IndexRow("missing-open", q, None))
        indexed = {s.slot: s for s in compare_metadata_and_files(rows, {p})}
        self.assertEqual(indexed[p].flags, {"path_collision"})
        self.assertEqual(indexed[q].flags, {"path_collision", "missing_file", "unfinished_row"})

    def test_row_count_guard_never_returns_a_partial_match(self):
        d = self.fixture
        with closing(sqlite3.connect(d.db)) as conn, conn:
            conn.executemany(
                "INSERT INTO recordings VALUES (?, ?, 'synthetic-server', ?, NULL, 'unused', 'local')",
                ((f"synthetic-{n}", self.SESSION, self.START) for n in range(MAX_RECORDS)),
            )
        self.assertEqual(len(d.projected_rows()), MAX_RECORDS)
        self.add("overflow", 0, None, "unused")
        with self.assertRaises(ValueError):
            d.projected_rows()

    def test_match_does_not_depend_on_row_order(self):
        p = self.slot(0)
        q = self.slot(1)
        rows = (IndexRow("z", p, None), IndexRow("a", p, self.START), IndexRow("b", q, None))
        self.assertEqual(compare_metadata_and_files(rows, {p}),
                         compare_metadata_and_files(tuple(reversed(rows)), {p}))


if __name__ == "__main__":
    unittest.main()
