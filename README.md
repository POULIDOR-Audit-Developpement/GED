# GED Aide à Domicile

GED documents clients et salariés (aide à domicile)

App fine générée par **INITIALISE v2** — socle POULIDOR `2.38.0`, backend **Rust** (axum + sqlx + hub-client embarqué).

- API : `http://localhost:46903` (port alloué, cf. `make sync-env`)
- Front : `http://localhost:46956` (React + @poulidor/hub-socle + HUBCSS)

## Fonctionnalités (v1 « Fiche + documents »)

- **Fiches** clients / salariés (garde anti-doublon homonymes à la création)
- **Documents** rattachés à une fiche avec type paramétrable (Contrat, Avenant, Justificatif, Diplôme), dates début/fin, statut actif/archivé
- **Upload multipart** multi-fichiers (limites : `GED_MAX_FILE_SIZE_BYTES` 50 Mo/fichier, `GED_MAX_FILES_PER_UPLOAD` 10, SHA-256 vérifiée)
- **Recherche par badges** (type, statut, personne) + vue globale paginée
- **Échéances** de contrats (J-30, regroupement en retard / semaine / mois)
- **Partage externe** via FileTransfert (dispatch M2M, traçabilité `ft_shares`)

## Stockage externe (obligatoire)

Les fichiers sont stockés sur un **volume hôte en bind mount** — `docker-compose.yml`
monte `${GED_STORAGE_DIR}:/app/uploads`. Le répertoire doit exister et appartenir à
**uid/gid 999** (appuser de l'image Rust — le template Python utilise 1000) :

```bash
sudo mkdir -p /mnt/data2/ged/uploads
sudo chown -R 999:999 /mnt/data2/ged
# .env :
GED_STORAGE_DIR=/mnt/data2/ged/uploads
```

Sans `GED_STORAGE_DIR` défini, le compose **refuse de démarrer** (fail-fast `:?`).
Arborescence interne (toujours générée serveur, confinement anti-traversée) :
`{kind}/{person_id}/{type_code}/{doc_id}_{filename}`, `kind` ∈ client | salarie | general.

## Partage externe (FileTransfert)

La dépendance est déclarée dans `backend/depends.yaml` (slug `file-transfert`), poussée
au Hub au register. Côté **FileTransfert**, créer une fois le flux `ged-share`
(Admin → Dispatch → Flux, app émettrice `ged-am`) avec sa destination (dépôt NAS/SFTP/HTTP
du tiers). La GED liste les flux via `GET /api/ft/flux` et pousse via
`POST /api/dispatch/m2m/flux/{flux_id}/push` (header `X-App-Slug: ged-am`) ; chaque envoi
est tracé en base (`ft_shares`). Les limites sont compatibles : `DISPATCH_MAX_UPLOAD_BYTES`
(FT, 100 Mo) > `GED_MAX_FILE_SIZE_BYTES` (50 Mo).

## Variables `.env` spécifiques GED

| Variable | Défaut | Rôle |
|---|---|---|
| `GED_STORAGE_DIR` | — (requis) | chemin hôte du bind mount de stockage |
| `GED_MAX_FILE_SIZE_BYTES` | 52428800 | taille max par fichier (422 au-delà) |
| `GED_MAX_FILES_PER_UPLOAD` | 10 | nb max de fichiers par dépôt |

## Démarrage

```bash
make sync-env                       # ports + subnet + version (idempotent)
docker compose build && docker compose up -d
make health                         # GET /api/health
```

Rôles Hub : `user` consulte/télécharge · `manager+` dépose/modifie/partage · `admin` gère les types.

## Développement

- Tests backend : `cargo test` (harnass RSA+wiremock+PG : `HUB_TEST_DATABASE_URL`)
- Vérification : skill app `verify-feature` ; conventions socle : `HUBsocle/docs/REFERENCE-APP-FINE.md`
- Mise à jour hub-client : `make sync-env` (script `sync_hub_client.py`) + matrice `HUBsocle/rust/CHANGELOG.md` — **jamais** `migrate-app-to-socle`.
