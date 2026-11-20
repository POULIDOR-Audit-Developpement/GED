#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""
Aligne APP_HUB_CLIENT_VERSION sur la crate hub-client embarquée.

App Rust : backend/Cargo.toml dépend de backend/hub-client (copie embarquée
par INITIALISE v2, parité hub_socle). Après une migration de template
(nouvelle version de hub-client), le .env doit suivre — sinon l'app prétend
tourner sur une version du contrat Hub différente de celle compilée (drift
silencieux de la matrice de compatibilité).

Appelé par `make sync-env` (donc make build / make up / make dev).
Miroir de scripts/sync_socle_version.py (apps python).

Sécurités :
- backend/hub-client/Cargo.toml absent ou illisible → exit 1 ACTIONNABLE ;
- .env absent → no-op silencieux (premier démarrage : update_env.py s'en
  charge, et .env.example porte déjà la version courante) ;
- idempotent : aucune écriture si déjà aligné ;
- divergence → .env réaligné + exit 1 avec message ACTIONNABLE : la
  PREMIÈRE commande échoue explicitement (rebuild de l'image api requis —
  le binaire embarque l'ancienne crate), la suivante passe (.env déjà
  aligné). Jamais de drift silencieux.
"""
import re
import sys
from pathlib import Path

APP_DIR = Path(__file__).resolve().parents[1]
ENV_PATH = APP_DIR / ".env"
CRATE_TOML = APP_DIR / "backend" / "hub-client" / "Cargo.toml"
ENV_KEY = "APP_HUB_CLIENT_VERSION"


def crate_version() -> str | None:
    """Version de la crate hub-client embarquée ([package] version="X.Y.Z")."""
    try:
        content = CRATE_TOML.read_text(encoding="utf-8")
    except OSError:
        return None
    match = re.search(r'^version\s*=\s*"(\d+\.\d+\.\d+)"', content, re.MULTILINE)
    return match.group(1) if match else None


def set_env_value(key: str, value: str) -> None:
    """Remplace (ou ajoute en fin) la ligne key=value du .env."""
    lines = ENV_PATH.read_text(encoding="utf-8").splitlines()
    for i, line in enumerate(lines):
        if line.startswith(f"{key}="):
            lines[i] = f"{key}={value}"
            break
    else:
        lines.append(f"{key}={value}")
    ENV_PATH.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> int:
    version = crate_version()
    if version is None:
        print(
            f"❌ Version de hub-client illisible : {CRATE_TOML}\n"
            f"   → backend/hub-client doit être la copie embarquée par "
            f"INITIALISE v2 (--backend rust).",
            file=sys.stderr,
        )
        return 1

    if not ENV_PATH.exists():
        # Pas de .env encore (premier démarrage) — pas notre rôle.
        return 0

    current = None
    for line in ENV_PATH.read_text(encoding="utf-8").splitlines():
        if line.startswith(f"{ENV_KEY}="):
            current = line.split("=", 1)[1].strip()
            break

    if current == version:
        return 0

    set_env_value(ENV_KEY, version)
    print(
        f"🔄 {ENV_KEY}: {current or '(absent)'} → {version} (hub-client embarqué)\n"
        f"ℹ️  Version alignée dans .env — rebuild de l'image api requis : "
        f"relancez la commande (make build / make up)."
    )
    return 1


if __name__ == "__main__":
    sys.exit(main())
