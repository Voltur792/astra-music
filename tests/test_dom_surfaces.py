import asyncio
from pathlib import Path

from src.plugin import AstraMusic


def test_ui_surfaces_use_sandboxed_html_entries_without_dom_access(tmp_path, monkeypatch):
    monkeypatch.setenv("ASTRA_MUSIC_DATA_DIR", str(tmp_path))
    contributions = asyncio.run(AstraMusic().get_ui_contributions())
    urls = {item.id: item.url for item in contributions}
    assert urls["music"] == "index.html?v=7"
    effect = next(item for item in contributions if item.id == "music-visualizer")
    assert effect.url == "visualizer.html?v=4"
    assert effect.slot == "background.front"
    assert effect.transparent and not effect.pointer_events
    assert "audio" not in effect.props
    assert "music-queue-overlay" not in urls
    ui = Path(__file__).resolve().parents[1] / "ui"
    for name in ("index.html", "visualizer.html", "page-bridge.js", "queue.js", "queue-window.html"):
        assert (ui / name).is_file()
    assert 'src="page-bridge.js?v=3"' in (ui / "index.html").read_text(encoding="utf-8")
    assert 'src="page-bridge.js"' in (ui / "visualizer.html").read_text(encoding="utf-8")
    manifest = Path(__file__).resolve().parents[1] / "plugin.toml"
    assert "dom_access" not in manifest.read_text(encoding="utf-8")
    assert 'await call("music_queue_window", anchor)' in (ui / "queue.js").read_text(encoding="utf-8")
