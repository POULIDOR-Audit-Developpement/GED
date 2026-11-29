# Design — Généralisation de la GED (ged-am)

Date : 2026-11-29 · Branche : `feat/ged-generalisation` · Statut : approuvé (utilisateur)

## Intention et pourquoi

La GED est aujourd'hui marquée par un intitulé sectoriel et force l'utilisateur à
choisir un type de document unique, obligatoire, identique pour tout un lot de
dépôt. On rend la GED générale : le type devient **optionnel**, applicable
**fichier par fichier** en multi-dépôt, avec un **catalogue élargi**. L'aperçu
**images** est ajouté au viewer existant (aujourd'hui limité aux PDF). La
détection automatique des types est une vision à terme, hors scope ici.

## Goals

- Retirer les mentions sectorielles de l'intitulé (README, `.env.example`, `Cargo.toml`,
  doc-comment `lib.rs`, `docs/API.md`) ; titre générique « GED ».
- Type de document **non obligatoire** : déposer un document sans type.
- Multi-dépôt : un type optionnel global « appliqué à tous » + **override par
  fichier** dans la liste du dépôt.
- Catalogue élargi (seed +10) : Facture, Devis, Attestation, Bulletin de
  salaire, Certificat, Pièce d'identité, RIB, Courrier/Correspondance,
  Assurance, Autre — en plus de Contrat, Avenant, Justificatif, Diplôme.
  Catalogue toujours éditable dans l'Admin.
- Aperçu images dans le viewer embarqué : PNG, JPEG, WebP, GIF.

## Non-goals / anti-goals

- **Auto-détection des types** : version future (vision utilisateur « à terme »).
- **Refonte du modèle de dossiers** : clients / salariés / docs généraux
  conservés tels quels (choix utilisateur).
- **Migration des données existantes** : les documents déjà typés gardent leur type.
- Pas de miniatures dans la liste (cache images : plus tard).
- Pas de formats exotiques au viewer (TIFF…) : téléchargement seul.

## Contraintes

- Backend Rust (axum + sqlx + PostgreSQL) — migrations SQL auto-appliquées au boot.
- Frontend React JSX + socle `@poulidor/hub-socle` + HUBCSS (tokens `--hub-*`,
  aucune valeur en dur, pas d'animation instable).
- Compatibilité : l'ancien champ unique `type_id` reste accepté côté API
  (tests existants `test_documents_v2.rs` et clients inchangés).
- Multi-dépôt reste **un seul appel** HTTP (atomicité + dédoublonnage SHA-256
  intra-lot conservés), max `GED_MAX_FILES_PER_UPLOAD` (10) et 50 Mo/fichier.

## Approches (décisions + rejetées)

1. **Type optionnel = FK nullable** (migration `DROP NOT NULL` sur
   `documents.type_id`). Rejeté : type factice « non classé » en seed —
   polluerait filtres/stats, supprimable par erreur dans l'Admin, non idiomatique.
2. **Multi-dépôt type par fichier = un seul appel** avec champ JSON `type_ids`
   aligné sur l'ordre des parties `files` ; rétro-compatible (`type_id` seul →
   appliqué à tous). Rejeté : N appels — perd l'atomicité et le dédoublonnage
   intra-lot.
3. **Aperçu image = branche dans le viewer existant** (`PdfViewer.jsx` →
   gestion `image/*` via `<img>` sur l'object-URL du blob déjà téléchargé,
   même fenêtre, même action œil ; `isPdfDocument` → `isViewableDocument`).
   Rejeté : viewer séparé — duplication d'en-tête/état pour rien.

## Le decided-how

- **Migration 006** : `ALTER TABLE documents ALTER COLUMN type_id DROP NOT NULL`
  + seed des 10 nouveaux types (`ON CONFLICT (code) DO NOTHING`), avec
  `applies_to`/`domain`/`retention_years` cohérents.
- **Backend** : `upload_documents` lit `type_ids` (JSON array nullable, aligné
  sur l'ordre des fichiers) en plus de `type_id` ; chaque type fourni est validé
  (existe + actif + cohérence `applies_to` + domaine habilité) ; NULL quand
  absent. Les contrôles de cohérence ne s'appliquent que si un type est fourni.
  Filtre liste : support « sans type » (`type_id IS NULL`). `type_libelle`
  nullable dans les réponses.
- **Frontend** : `DocumentUpload` — select « Type (optionnel, appliqué à tous) »
  + select d'override par fichier, aucune validation bloquante ;
  `DocumentsTable` — badge « Sans type » ; `BadgeFilter` — option « Sans type » ;
  `DocumentEditDialog` — type vidable ; viewer — branche image (zoom
  ajustement largeur / +/- en `transform`, sans animation).
- **Mentions** : nettoyage des 5 occurrences + titre app.

## Laissé au builder

- Ordre exact des champs multipart et sérialisation `type_ids` (JSON string).
- Détails d'UI dans les conventions existantes (`.hub-*`, `DocumentUpload`).
- Tests : upload sans type, lot mixte (avec/sans), compat `type_id` seul,
  filtre sans type, branche image du viewer.
- Vérification finale : cycle Docker/make de l'app (`verify-feature`).
