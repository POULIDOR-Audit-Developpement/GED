# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Tests des profils MCP (everyday/support/full) et de hub_parc_state.

Contenus des profils = spec docs/superpowers/specs/2026-11-04-mcp-profils-design.md §3 (fait foi).
"""
import sys
import os
from unittest.mock import patch

import pytest

# Ajouter le parent au path pour que hub_mcp.tools importe (comme test_server.py)
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", ".."))

from mcp.server import Server
from mcp.types import ListToolsRequest, CallToolRequest, CallToolRequestParams, Tool

from hub_mcp.tools import (
    DEFAULT_PROFILE,
    HANDLERS,
    PROFILE_EVERYDAY_IDS,
    PROFILE_SUPPORT_EXTRA_IDS,
    TOOLS,
    VALID_PROFILES,
    filter_tools_by_profile,
    register_all_tools,
    resolve_profile,
)


def _mk_tool(name):
    return Tool(name=name, description="", inputSchema={"type": "object", "properties": {}, "required": []})


def _fake_registry(names):
    return [_mk_tool(n) for n in names], {n: (lambda a: None) for n in names}


class TestResolveProfile:
    def test_resolve_profile_default(self):
        assert resolve_profile(argv=[], environ={}) == "everyday"

    def test_resolve_profile_from_argv(self):
        assert resolve_profile(argv=["--profile", "support"], environ={}) == "support"

    def test_resolve_profile_from_env(self):
        assert resolve_profile(argv=[], environ={"HUB_MCP_PROFILE": "full"}) == "full"

    def test_resolve_profile_arg_beats_env(self):
        assert resolve_profile(argv=["--profile", "support"], environ={"HUB_MCP_PROFILE": "full"}) == "support"

    def test_resolve_profile_unknown_raises(self):
        with pytest.raises(ValueError, match="everyday"):
            resolve_profile(argv=["--profile", "nope"], environ={})

    def test_resolve_profile_missing_value_raises(self):
        with pytest.raises(ValueError):
            resolve_profile(argv=["--profile"], environ={})

    def test_resolve_profile_equals_form(self):
        assert resolve_profile(argv=["--profile=support"], environ={}) == "support"

    def test_resolve_profile_equals_empty_raises(self):
        with pytest.raises(ValueError):
            resolve_profile(argv=["--profile="], environ={})


class TestFilterTools:
    def test_filter_full_is_identity(self):
        tools, handlers = _fake_registry(["hub_health", "hub_user_create"])
        t2, h2 = filter_tools_by_profile(tools, handlers, "full")
        assert t2 is tools and h2 is handlers

    def test_filter_support_superset(self):
        names = sorted(PROFILE_EVERYDAY_IDS | PROFILE_SUPPORT_EXTRA_IDS)
        tools, handlers = _fake_registry(names)
        t2, h2 = filter_tools_by_profile(tools, handlers, "support")
        assert {t.name for t in t2} == set(names)
        assert set(h2) == set(names)

    def test_filter_everyday_exact(self):
        tools, handlers = _fake_registry(sorted(PROFILE_EVERYDAY_IDS))
        t2, h2 = filter_tools_by_profile(tools, handlers, "everyday")
        assert {t.name for t in t2} == set(PROFILE_EVERYDAY_IDS)
        assert set(h2) == set(PROFILE_EVERYDAY_IDS)

    def test_filter_mirror_handlers(self):
        names = sorted(PROFILE_EVERYDAY_IDS | PROFILE_SUPPORT_EXTRA_IDS | {"hub_user_create"})
        tools, handlers = _fake_registry(names)
        for profile in ("everyday", "support"):
            t2, h2 = filter_tools_by_profile(tools, handlers, profile)
            assert set(h2) == {t.name for t in t2}

    def test_filter_unknown_profile_raises(self):
        with pytest.raises(ValueError):
            filter_tools_by_profile([], {}, "nope")


class TestProfileIdsAgainstRealRegistry:
    def test_everyday_ids_subset_of_real_tools(self):
        real = {t.name for t in TOOLS}
        assert PROFILE_EVERYDAY_IDS <= real

    def test_support_ids_subset_of_real_tools(self):
        real = {t.name for t in TOOLS}
        assert (PROFILE_EVERYDAY_IDS | PROFILE_SUPPORT_EXTRA_IDS) <= real

    def test_everyday_included_in_support(self):
        support = PROFILE_EVERYDAY_IDS | PROFILE_SUPPORT_EXTRA_IDS
        assert PROFILE_EVERYDAY_IDS < support


# Outils sensibles réservés au profil full (chantier C1 — durcissement).
FULL_ONLY_IDS = {"hub_raw_call", "hub_backup_restore", "hub_atelier_close_all"}


class TestFullOnlyTools:
    def test_destructive_and_raw_call_are_full_only(self):
        everyday = {t.name for t in filter_tools_by_profile(TOOLS, HANDLERS, "everyday")[0]}
        support = {t.name for t in filter_tools_by_profile(TOOLS, HANDLERS, "support")[0]}
        full = {t.name for t in filter_tools_by_profile(TOOLS, HANDLERS, "full")[0]}
        for tool_id in FULL_ONLY_IDS:
            assert tool_id not in everyday
            assert tool_id not in support
            assert tool_id in full

    def test_full_only_ids_still_in_registry(self):
        """Les 3 outils quittent le profil support, PAS le registre (full les sert)."""
        names = {t.name for t in TOOLS}
        for tool_id in FULL_ONLY_IDS:
            assert tool_id in names
            assert tool_id in HANDLERS

    def test_profile_counts_exact(self):
        """Comptes EXACTS des profils : everyday=21, support=46, full=66."""
        assert len(PROFILE_EVERYDAY_IDS) == 21
        assert len(PROFILE_EVERYDAY_IDS | PROFILE_SUPPORT_EXTRA_IDS) == 46
        assert len(TOOLS) == 66
        assert len(HANDLERS) == 66


class TestParcState:
    @pytest.mark.asyncio
    async def test_parc_state_aggregates_real_formats(self):
        """Formats de réponse RÉELS du Hub (listes nues, utc_now) — review C1."""
        from hub_mcp import tools as m

        async def fake_call(path, method="GET", **kwargs):
            if path == "/api/health":
                return {"status": "healthy", "version": "2.3.1"}
            if path == "/api/system/time":
                return {"utc_now": "2026-11-04T10:00:00Z", "epoch_ms": 1798000000000}
            if path == "/api/apps/":
                # LISTE NUE (routes/apps.py) — sans port ni is_healthy (retirés de AppResponse)
                return [
                    {"slug": "app-exemple", "name": "APP_EXEMPLE", "is_shared_service": False},
                    {"slug": "exemple-service", "name": "EXEMPLE_SERVICE", "is_shared_service": True},
                ]
            if path == "/api/users/":
                return [{"username": "a"}, {"username": "b"}]
            if path == "/api/messages/me/unread-count":
                return {"count": 3}
            raise AssertionError(f"endpoint inattendu: {path}")

        with patch("hub_mcp.tools.hub_client.call_hub_endpoint", side_effect=fake_call):
            result = await m._handle_parc_state({})

        assert result["hub"] == {"health": "healthy", "version": "2.3.1", "time": "2026-11-04T10:00:00Z"}
        assert result["apps"][0] == {"slug": "app-exemple", "name": "APP_EXEMPLE", "port": None, "healthy": None, "is_shared": False}
        assert result["apps"][1]["is_shared"] is True
        assert result["users_count"] == 2
        assert result["unread_messages"] == 3
        assert result["shared_services"] == ["exemple-service"]

    @pytest.mark.asyncio
    async def test_parc_state_degrades_gracefully(self):
        from hub_mcp import tools as m

        async def fake_call(path, method="GET", **kwargs):
            if path == "/api/users/":
                raise RuntimeError("hub down")
            if path == "/api/health":
                return {"status": "healthy", "version": "2.3.1"}
            if path == "/api/apps/":
                return [{"slug": "app-exemple", "name": "APP_EXEMPLE", "is_shared_service": False}]
            if path == "/api/system/time":
                return {"utc_now": "2026-11-04T10:00:00Z", "epoch_ms": 1798000000000}
            if path == "/api/messages/me/unread-count":
                return {"count": 0}
            raise AssertionError(path)

        with patch("hub_mcp.tools.hub_client.call_hub_endpoint", side_effect=fake_call):
            result = await m._handle_parc_state({})

        assert result["users_count"] is None
        assert result["hub"]["health"] == "healthy"
        assert result["apps"][0]["slug"] == "app-exemple"
        assert result["unread_messages"] == 0

    @pytest.mark.asyncio
    async def test_parc_state_unexpected_shapes_give_null(self):
        """Succès HTTP 200 avec forme inattendue -> null (« inconnu »), jamais [] (« vide ») — review I1."""
        from hub_mcp import tools as m

        async def fake_call(path, method="GET", **kwargs):
            if path == "/api/apps/":
                return {"unexpected": True}
            if path == "/api/users/":
                return {"foo": 1}
            if path == "/api/system/time":
                return {}
            if path == "/api/health":
                return {"status": "healthy", "version": "2.3.1"}
            if path == "/api/messages/me/unread-count":
                return {"count": 1}
            raise AssertionError(path)

        with patch("hub_mcp.tools.hub_client.call_hub_endpoint", side_effect=fake_call):
            result = await m._handle_parc_state({})

        assert result["apps"] is None
        assert result["shared_services"] is None
        assert result["users_count"] is None
        assert result["hub"]["time"] is None
        assert result["hub"]["health"] == "healthy"


class TestRegisterWithProfile:
    @pytest.mark.asyncio
    async def test_register_default_exposes_everyday_only(self):
        server = Server("hub-tools-prof-everyday")
        register_all_tools(server)
        result = await server.request_handlers[ListToolsRequest](None)
        names = {t.name for t in result.root.tools}
        assert names == set(PROFILE_EVERYDAY_IDS)

    @pytest.mark.asyncio
    async def test_register_support_full_hierarchy(self):
        s_support = Server("hub-tools-prof-support")
        register_all_tools(s_support, profile="support")
        support = {t.name for t in (await s_support.request_handlers[ListToolsRequest](None)).root.tools}
        assert "hub_backup_trigger" in support
        assert "hub_user_create" not in support
        assert set(PROFILE_EVERYDAY_IDS) <= support

        s_full = Server("hub-tools-prof-full")
        register_all_tools(s_full, profile="full")
        full = {t.name for t in (await s_full.request_handlers[ListToolsRequest](None)).root.tools}
        assert len(full) == 66

    @pytest.mark.asyncio
    async def test_register_filtered_handler_rejects_hidden_tool(self):
        server = Server("hub-tools-prof-hidden")
        register_all_tools(server)
        req = CallToolRequest(
            method="tools/call",
            params=CallToolRequestParams(name="hub_user_create", arguments={}),
        )
        result = await server.request_handlers[CallToolRequest](req)
        assert "Tool inconnu" in result.root.content[0].text
