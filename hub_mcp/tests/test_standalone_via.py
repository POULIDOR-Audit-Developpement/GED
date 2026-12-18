# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests du marqueur ``X-Hub-Via: hub-mcp`` émis par le client standalone.

Le marqueur identifie les appels émis par hub-mcp ; il est posé par hub-mcp,
jamais globalement par le socle (les appels natifs des apps ne sont pas marqués).
"""

import sys
import os

# Ajouter le parent (hub-mcp/) au path, comme test_server.py
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", ".."))

from hub_mcp.standalone_client import StandaloneHubClient, _via_headers


def test_standalone_headers_carry_via_marker():
    h = _via_headers({"Authorization": "Bearer x"})
    assert h["X-Hub-Via"] == "hub-mcp"
    assert h["Authorization"] == "Bearer x"


def test_via_marker_not_overridden_by_extra():
    h = _via_headers({"X-Hub-Via": "fake"})
    assert h["X-Hub-Via"] == "hub-mcp"


def test_via_headers_without_extra():
    """Cas du login : marqueur seul, sans Authorization."""
    h = _via_headers()
    assert h == {"X-Hub-Via": "hub-mcp"}


async def test_call_hub_endpoint_sends_via_marker(monkeypatch):
    """Chaque appel authentifié du client standalone porte le marqueur."""
    import hub_mcp.standalone_client as sc

    captured = {}

    class _Resp:
        status_code = 200

        def json(self):
            return {"ok": True}

    def fake_request(method, url, json=None, params=None, data=None,
                     headers=None, timeout=None, follow_redirects=False):
        captured["headers"] = headers
        return _Resp()

    monkeypatch.setattr(sc.httpx, "request", fake_request)
    monkeypatch.setenv("HUB_BASE_URL", "http://192.0.2.10:8000")
    monkeypatch.setenv("HUB_ADMIN_USERNAME", "admin")
    monkeypatch.setenv("HUB_ADMIN_PASSWORD", "pw")

    client = StandaloneHubClient()
    client._token = "tok"  # skip login
    result = await client.call_hub_endpoint("/api/health", method="GET")

    assert result == {"ok": True}
    assert captured["headers"]["X-Hub-Via"] == "hub-mcp"
    assert captured["headers"]["Authorization"] == "Bearer tok"
