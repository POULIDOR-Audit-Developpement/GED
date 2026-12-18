# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""
Serveur MCP stdio exposant les outils Hub.
Point d'entrée: python -m hub_mcp.server
"""
import asyncio
import sys
import os

# Ajouter le dossier parent au path pour importer backend.*
sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from mcp.server import Server
from mcp.server.stdio import stdio_server
from hub_mcp.tools import register_all_tools, resolve_profile


def main():
    try:
        profile = resolve_profile()
    except ValueError as e:
        print(f"ERREUR: {e}", file=sys.stderr)
        sys.exit(2)
    server = Server("hub-tools")
    register_all_tools(server, profile=profile)

    async def run():
        async with stdio_server() as (read, write):
            await server.run(read, write, server.create_initialization_options())

    asyncio.run(run())


if __name__ == "__main__":
    main()
