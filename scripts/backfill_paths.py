#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

"""Backfill OPTIONNEL du nommage v2 de la GED ged-am.

Optionnel — les anciens chemins restent fonctionnels (stored_path = source de
vérité) : aucun renommage n'est requis, l'API résout le fichier via la colonne
`documents.stored_path` quel que soit son format. Ce script ne fait
qu'HOMOGÉNÉISER volontairement le volume vers l'arborescence v2 :

    {kind}/{person_id}/{type_code}/{YYYY}/{MM}/{doc_id}.{ext}

- `kind`/`person_id`/`type_code` relus en base (fiche + type du document),
  document général → kind="general", person="none" (cohérence backend) ;
- `YYYY`/`MM` depuis `created_at` (UTC) lu en base via
  `docker compose exec postgres psql -Atc ...` ;
- extension recalculée comme le backend (`safe_extension` : minuscule,
  [a-z0-9], ≤ 8 caractères, repli "bin") — le nom original n'entre plus
  dans le chemin.

Comportement :
- DRY-RUN PAR DÉFAUT : affiche les renommages + l'UPDATE `stored_path`
  correspondant, n'écrit RIEN (ni fichiers, ni base) ;
- `--apply` pour exécuter, avec confirmation LIGNE PAR LIGNE
  (`--yes` pour tout accepter d'un coup) ;
- jamais de suppression : uniquement des renommages (`os.rename`) ; une cible
  qui existe DÉJÀ sur le volume (collision) est REFUSÉE sans aucun
  renommage — vérifiée à l'inventaire puis re-vérifiée juste avant chaque
  rename (POSIX `os.rename` remplacerait sinon silencieusement la cible) ;
  un fichier introuvable sur le volume est ignoré (jamais recréé) ;
- l'UPDATE suit le renommage (jamais l'inverse) et ne touche pas
  `updated_at` (chemin technique, l'historique du document est préservé) ;
  un UPDATE sans effet (soft-delete concurrent) est signalé en warning ;
- les chemins suspects (absolus, "..", composants non alnum/dash) sont
  ignorés avec un avertissement — même politique de confinement que le
  backend (`is_safe_component`) ;
- les lignes psql mal formées (≠ 6 champs) sont comptées et signalées
  (⚠️), jamais ignorées silencieusement ;
- CODE DE SORTIE : 0 sans avertissement ; 1 si au moins un ⚠️ a été émis
  (ligne mal formée, chemin suspect, fichier introuvable, UPDATE sans
  effet…) — détectable par un wrapper ; 2 en erreur d'environnement
  (volume ou base indisponible).

Usage :
    python3 scripts/backfill_paths.py                 # dry-run
    python3 scripts/backfill_paths.py --apply         # exécution confirmée
    python3 scripts/backfill_paths.py --apply --yes   # exécution sans prompt
    python3 scripts/backfill_paths.py --storage-dir /mnt/data2/ged/uploads
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from datetime import date
from pathlib import Path

APP_ROOT = Path(__file__).resolve().parent.parent
ENV_FILE = APP_ROOT / ".env"

# Composants sûrs (miroir backend storage::is_safe_component) : alnum ASCII
# + dash, non vide. Le point de l'extension est géré à part.
SAFE_COMPONENT = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]*$")


def log(message: str) -> None:
    print(message, flush=True)


def load_env() -> dict[str, str]:
    """Lit les clés utiles du .env (POSTGRES_*, APP_SLUG, GED_STORAGE_DIR)."""
    env: dict[str, str] = {}
    if ENV_FILE.exists():
        for line in ENV_FILE.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, _, value = line.partition("=")
            env[key.strip()] = value.strip()
    return env


def psql(env: dict[str, str], sql: str) -> str:
    """Exécute une requête en lecture via `docker compose exec postgres psql`."""
    user = env.get("POSTGRES_USER", "app_user")
    database = env.get("POSTGRES_DB", "app_db")
    result = subprocess.run(
        [
            "docker", "compose", "exec", "-T", "postgres",
            "psql", "-U", user, "-d", database, "-At", "-F", "\t", "-c", sql,
        ],
        cwd=APP_ROOT,
        capture_output=True,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(f"psql a échoué ({result.returncode}) : {result.stderr.strip()}")
    return result.stdout


def sql_quote(value: str) -> str:
    """Échappe les apostrophes pour un littéral SQL (défensif — les valeurs
    construites ici sont déjà validées SAFE_COMPONENT)."""
    return value.replace("'", "''")


def safe_extension(filename: str) -> str:
    """Miroir backend storage::safe_extension : minuscule, [a-z0-9], ≤ 8 car.,
    repli "bin" (dotfile, vide, dégénéré)."""
    if "." not in filename:
        return "bin"
    stem, ext = filename.rsplit(".", 1)
    if not stem:
        return "bin"
    filtered = re.sub(r"[^a-z0-9]", "", ext.lower())
    if not filtered or len(filtered) > 8:
        return "bin"
    return filtered


def fetch_documents(env: dict[str, str]) -> tuple[list[dict[str, str]], int]:
    """Documents actifs : id, stored_path, kind, type_code, person, YYYY-MM.

    Retourne (lignes, nb_mal_formées) : une ligne psql ≠ 6 champs est
    signalée (⚠️ + compteur) au lieu d'être ignorée silencieusement —
    le total alimente le code de sortie (1 si avertissements).
    """
    rows: list[dict[str, str]] = []
    malformed = 0
    output = psql(
        env,
        "SELECT d.id, d.stored_path, COALESCE(p.kind, 'general'), t.code, "
        "COALESCE(d.person_id, 'none'), "
        "to_char(d.created_at AT TIME ZONE 'UTC', 'YYYY-MM') "
        "FROM documents d "
        "JOIN document_types t ON t.id = d.type_id "
        "LEFT JOIN persons p ON p.id = d.person_id "
        "WHERE d.deleted_at IS NULL "
        "ORDER BY d.created_at, d.id;",
    )
    for line in output.splitlines():
        fields = line.split("\t")
        if len(fields) != 6:
            malformed += 1
            log(
                f"⚠️  ligne psql mal formée ({len(fields)} champ(s) au lieu de 6), "
                f"ignorée : {line!r}"
            )
            continue
        doc_id, stored_path, kind, type_code, person, year_month = fields
        rows.append(
            {
                "id": doc_id,
                "stored_path": stored_path,
                "kind": kind,
                "type_code": type_code,
                "person": person,
                "year_month": year_month,
            }
        )
    return rows, malformed


def expected_path(row: dict[str, str], filename: str) -> str | None:
    """Chemin v2 attendu — None si un composant n'est pas sûr (confinement)."""
    parts = [
        row["kind"],
        row["person"],
        row["type_code"],
        row["year_month"][:4],
        row["year_month"][5:7],
        f"{row['id']}.{safe_extension(filename)}",
    ]
    for component in parts[:-1]:
        if not SAFE_COMPONENT.match(component):
            return None
    return "/".join(parts)


def is_stored_path_safe(stored_path: str) -> bool:
    """Refuse absolu, '..' ou composants suspects (miroir backend). Les
    répertoires sont strictement alnum/dash ; le nom de fichier (dernier
    composant) accepte en plus `.` et `_` (v1 : `{doc_id}_{filename}`,
    v2 : `{doc_id}.{ext}`)."""
    candidate = Path(stored_path)
    if candidate.is_absolute() or ".." in candidate.parts:
        return False
    parts = candidate.parts
    if not parts:
        return False
    dirs, filename = parts[:-1], parts[-1]
    if not all(SAFE_COMPONENT.match(part) for part in dirs):
        return False
    return bool(re.match(r"^[A-Za-z0-9][A-Za-z0-9._-]*$", filename))


def run_update(env: dict[str, str], doc_id: str, new_path: str) -> bool:
    """UPDATE `stored_path` (après le rename) — True si une ligne modifiée.

    0 ligne modifiée = soft-delete concurrent (le document a été supprimé
    entre l'inventaire et l'UPDATE) : signalé en ⚠️ par l'appelant, ce
    n'est PAS une erreur — le fichier renommé d'un document supprimé est
    sans conséquence (stored_path d'un soft-deleted n'est plus lu).
    """
    result = psql(
        env,
        "UPDATE documents SET stored_path = "
        f"'{sql_quote(new_path)}' WHERE id = '{sql_quote(doc_id)}' "
        "AND deleted_at IS NULL;",
    ).strip()
    if result != "UPDATE 1":
        log(
            f"⚠️  UPDATE sans effet ({result or 'sortie vide'}) : document "
            f"soft-deleted entre-temps (suppression concurrente) — {doc_id}"
        )
        return False
    return True


def confirm(label: str, allow_all: bool) -> str:
    """Prompt ligne par ligne : y / n / a(ll) / q(uit)."""
    while True:
        choices = "y/n/a/q" if allow_all else "y/n/q"
        answer = input(f"  Appliquer ? [{choices}] : ").strip().lower()
        if answer in ("y", "n", "q") or (allow_all and answer == "a"):
            return answer
        log(f"  Réponse invalide ({label}).")


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Backfill OPTIONNEL du nommage v2 (dry-run par défaut).",
        epilog=(
            "Code de sortie : 0 = aucun avertissement ; 1 = au moins un "
            "avertissement (⚠️ ligne psql mal formée, chemin suspect, fichier "
            "introuvable, UPDATE sans effet — soft-delete concurrent…) — "
            "détectable par un wrapper ; 2 = erreur d'environnement (volume "
            "ou base indisponible). Dry-run : n'écrit jamais."
        ),
    )
    parser.add_argument(
        "--storage-dir",
        default=None,
        help="GED_STORAGE_DIR (défaut : valeur du .env de l'app)",
    )
    parser.add_argument(
        "--apply", action="store_true",
        help="exécuter réellement (défaut : dry-run, aucune écriture)",
    )
    parser.add_argument(
        "--yes", action="store_true",
        help="avec --apply : ne pas confirmer ligne par ligne",
    )
    args = parser.parse_args()

    env = load_env()
    storage_dir = Path(args.storage_dir or env.get("GED_STORAGE_DIR", "")).expanduser()
    if not str(storage_dir):
        log("❌ GED_STORAGE_DIR introuvable (.env) — passer --storage-dir.")
        return 2
    if not storage_dir.is_dir():
        log(f"❌ Répertoire de stockage introuvable : {storage_dir}")
        return 2

    try:
        documents, malformed_rows = fetch_documents(env)
    except RuntimeError as err:
        log(f"❌ {err}")
        log("   (la base doit être démarrée : docker compose up -d postgres)")
        return 2

    mode = "APPLY (confirmation ligne par ligne)" if args.apply else "DRY-RUN (aucune écriture)"
    log(f"=== Backfill nommage v2 — {mode} ===")
    log(f"    volume     : {storage_dir}")
    log(f"    documents  : {len(documents)}")

    claimed: set[str] = set()
    # (row, cible, collision disque) — collision = un fichier existe DÉJÀ au
    # chemin cible : la ligne est affichée mais le rename sera REFUSÉ (POSIX
    # os.rename remplacerait silencieusement la cible → destruction).
    actions: list[tuple[dict[str, str], str, bool]] = []
    already_v2 = 0
    warnings = malformed_rows
    collisions = 0

    for row in documents:
        old = row["stored_path"]
        if not is_stored_path_safe(old):
            log(f"⚠️  {row['id']} : chemin suspect en base, ignoré : {old!r}")
            warnings += 1
            continue
        filename = Path(old).name
        new = expected_path(row, filename)
        if new is None:
            log(f"⚠️  {row['id']} : composants hors alnum/dash, ignoré")
            warnings += 1
            continue
        if new == old:
            already_v2 += 1
            continue
        if new in claimed:
            log(f"⚠️  {row['id']} : cible déjà prise par un autre document, ignoré : {new}")
            warnings += 1
            continue
        if not (storage_dir / old).is_file():
            log(f"⚠️  {row['id']} : fichier introuvable sur le volume ({old}), ignoré")
            warnings += 1
            continue
        # Garde de collision SUR DISQUE (inventaire) : un fichier existe déjà
        # au chemin cible → le rename serait destructeur sur POSIX. La ligne
        # reste listée (affichée avec le marqueur ⚠️ en dry-run comme en
        # apply) mais le renommage sera refusé avant exécution (2e garde).
        disk_collision = (storage_dir / new).exists()
        if disk_collision:
            collisions += 1
        claimed.add(new)
        actions.append((row, new, disk_collision))

    log(f"    déjà conforme v2 : {already_v2}")
    log(f"    à renommer       : {len(actions)}")
    if collisions:
        log(f"    collisions cible : {collisions} (renommages refusés)")
    if warnings:
        log(f"    avertissements   : {warnings}")

    if not actions:
        log("\nRien à faire — toutes les dates de stockage sont déjà conformes v2.")
        return 1 if warnings else 0

    done = 0
    refused = 0
    quit_requested = False
    for index, (row, new, disk_collision) in enumerate(actions, start=1):
        old = row["stored_path"]
        update_sql = (
            f"UPDATE documents SET stored_path = '{sql_quote(new)}' "
            f"WHERE id = '{sql_quote(row['id'])}' AND deleted_at IS NULL;"
        )
        log(f"\n--- [{index}/{len(actions)}] {row['id']} ---")
        log(f"  ancien  : {old}")
        log(f"  nouveau : {new}")
        log(f"  UPDATE  : {update_sql}")
        if disk_collision:
            log("  ⚠️  COLLISION : la cible existe déjà sur le volume — renommage refusé (aucune destruction)")

        if not args.apply:
            continue

        if not args.yes:
            answer = confirm(row["id"], allow_all=True)
            if answer == "n":
                continue
            if answer == "q":
                quit_requested = True
                break
            if answer == "a":
                args.yes = True

        # Garde de collision SUR DISQUE (re-vérification au moment du
        # rename) : le fichier cible peut être apparu depuis l'inventaire
        # (TOCTOU — l'apply peut attendre une confirmation) ou avoir été
        # créé par un renommage précédent de cette même exécution. POSIX
        # os.rename remplacerait silencieusement cette cible.
        if (storage_dir / new).exists():
            log("  ❌ renommage refusé : la cible existe déjà (aucune destruction) — UPDATE non exécuté")
            refused += 1
            continue
        # 1. renommage, 2. SEULEMENT ENSUITE l'UPDATE (stored_path reste la
        # source de vérité).
        try:
            os.rename(storage_dir / old, storage_dir / new)
        except OSError as err:
            log(f"  ❌ renommage impossible ({err}) — UPDATE non exécuté")
            warnings += 1
            continue
        try:
            if not run_update(env, row["id"], new):
                warnings += 1
                continue
        except RuntimeError as err:
            log(f"  ❌ UPDATE échoué ({err}) — fichier renommé, base à corriger manuellement")
            warnings += 1
            continue
        done += 1
        log("  ✅ renommé + UPDATE exécuté")

    log("\n=== Résumé ===")
    if args.apply:
        log(f"    renommages exécutés : {done}")
        if refused:
            log(f"    renommages refusés  : {refused} (collision — cible intacte)")
        if quit_requested:
            log("    arrêt demandé — relancer le script pour traiter le reste.")
    else:
        log("    renommages exécutés : 0 (dry-run — relancer avec --apply)")
    if warnings:
        log(f"    avertissements      : {warnings}")
    # Wrapper-détectable : 1 dès qu'un ⚠️ a été émis (dry-run comme apply),
    # 0 seulement si tout s'est déroulé sans avertissement.
    return 1 if warnings else 0


if __name__ == "__main__":
    sys.exit(main())
