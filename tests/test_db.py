import pytest

import app.db as db


@pytest.mark.asyncio
async def test_db_wal_foreign_keys_and_settings(tmp_path):
    db_file = tmp_path / "test_wal.db"
    conn = await db.init_db(db_file)
    try:
        async with conn.execute("PRAGMA journal_mode;") as cur:
            row = await cur.fetchone()
            assert str(row[0]).lower() == "wal"

        async with conn.execute("PRAGMA foreign_keys;") as cur:
            row = await cur.fetchone()
            assert int(row[0]) == 1

        settings = await db.get_all_settings()
        assert settings["max_parallel_chapters"] == 2
        assert settings["default_formats"] == ["cbz"]

        updated = await db.save_settings({"max_parallel_chapters": 4, "dedupe_manga": False})
        assert updated["max_parallel_chapters"] == 4
        assert updated["dedupe_manga"] is False
    finally:
        await db.close_db()


@pytest.mark.asyncio
async def test_db_crud_images_exports_and_resume_interrupted_jobs(tmp_path):
    db_file = tmp_path / "test_crud.db"
    await db.init_db(db_file)
    try:
        series_id = await db.upsert_series(
            url="https://example.test/series/1",
            domain="example.test",
            title="Test Series",
            slug="test-series",
        )
        # Upsert same URL updates title/slug and returns same id
        same_series_id = await db.upsert_series(
            url="https://example.test/series/1",
            domain="example.test",
            title="Test Series Updated",
            slug="test-series-updated",
        )
        assert same_series_id == series_id

        batch_id = await db.create_batch(series_id, ["cbz", "pdf"])

        j1 = await db.create_job(
            batch_id=batch_id,
            series_id=series_id,
            chapter_url="https://example.test/ch/1",
            chapter_title="Chapter 1",
            chapter_number=1.0,
            chapter_slug="chapter-001",
            status="downloading",
            mode="http",
            reading_mode="vertical",
            output_dir=str(tmp_path / "dl"),
        )
        j2 = await db.create_job(
            batch_id=batch_id,
            series_id=series_id,
            chapter_url="https://example.test/ch/2",
            chapter_title="Chapter 2",
            chapter_number=2.0,
            chapter_slug="chapter-002",
            status="resolving",
        )
        j3 = await db.create_job(
            batch_id=batch_id,
            series_id=series_id,
            chapter_url="https://example.test/ch/3",
            chapter_title="Chapter 3",
            chapter_number=3.0,
            chapter_slug="chapter-003",
            status="completed",
        )
        j4 = await db.create_job(
            batch_id=batch_id,
            series_id=series_id,
            chapter_url="https://example.test/ch/4",
            chapter_title="Chapter 4",
            chapter_number=4.0,
            chapter_slug="chapter-004",
            status="paused",
        )

        # Joined fields on get_job
        got1 = await db.get_job(j1)
        assert got1 is not None
        assert got1["series_title"] == "Test Series Updated"
        assert got1["export_formats"] == ["cbz", "pdf"]

        # Reorder jobs
        await db.reorder_jobs([j3, j1, j2])
        ordered = await db.list_jobs()
        assert [j["id"] for j in ordered[:3]] == [j3, j1, j2]

        # Multi-status filter
        filtered = await db.list_jobs(status="completed,paused")
        assert {j["id"] for j in filtered} == {j3, j4}

        # Images CRUD & failed query
        await db.replace_job_images(j1, [
            "https://cdn.example.test/1.jpg",
            "https://cdn.example.test/2.jpg",
        ])
        await db.update_image(j1, 1, status="done", path="/tmp/0001.jpg", bytes=40000)
        await db.update_image(j1, 2, status="failed", error_code="HTTP_403", error_message="Forbidden")
        imgs = await db.get_job_images(j1)
        assert len(imgs) == 2
        assert imgs[0]["idx"] == 1 and imgs[0]["status"] == "done"
        failed = await db.get_failed_images(j1)
        assert len(failed) == 1 and failed[0]["idx"] == 2

        # Exports & downloaded URLs
        await db.record_export(j3, "cbz", "/tmp/chapter-003.cbz", 12345)
        exps = await db.get_job_exports(j3)
        assert len(exps) == 1 and exps[0]["format"] == "cbz"
        assert await db.get_downloaded_chapter_urls() == {"https://example.test/ch/3"}

        # Resume interrupted jobs resets downloading/resolving/exporting -> queued, keeps completed/paused
        reset_count = await db.reset_interrupted_jobs()
        assert reset_count == 2
        assert (await db.get_job(j1))["status"] == "queued"
        assert (await db.get_job(j2))["status"] == "queued"
        assert (await db.get_job(j3))["status"] == "completed"
        assert (await db.get_job(j4))["status"] == "paused"

        # Delete job cascades images & exports
        assert await db.delete_job(j1) is True
        assert await db.get_job(j1) is None
        assert await db.get_job_images(j1) == []
        assert await db.delete_job(j1) is False
    finally:
        await db.close_db()
