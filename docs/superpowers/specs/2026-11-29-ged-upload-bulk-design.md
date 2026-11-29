# Design — Dépôt en masse : doublons ignorés, 1000 fichiers (ged-am)

Date : 2026-11-29 · Branche : `feat/ged-upload-bulk` · Statut : approuvé (utilisateur,
builder-check passé — rulings marquage-avant-validations / reason / conservés-d'abord
inscrites ; visualisation du doublon demandée) · Prérequis : main 0.10.0

## Intention et pourquoi

Deux frictions constatées à l'usage (capture utilisateur) :

1. **Un contenu identique rejette TOUT le dépôt** (409 « Document identique
   déjà présent », vérifié avant toute écriture, périmètre global). Or un
   même **nom** ne signifie pas un même document — seul le contenu à
   l'identique (SHA-256) confirme un doublon — et en dépôt de masse les
   doublons sont normaux : ils doivent être **ignorés**, pas fatals.
2. **Limite de 10 fichiers/dépôt** : les imports d'archives en masse
   (jusqu'à 1000 fichiers) doivent passer ; le traitement est **déjà une
   file** (jobs du worker, asynchrone) — seule la limite pose problème.

Décision utilisateur : le périmètre du doublon reste **GLOBAL** (contenu
identique = même document, où qu'il soit dans la GED → le fichier est
ignoré).

## Goals

- Un fichier au contenu identique à un document **existant vivant** est
  **ignoré** (ni erreur, ni blocage) ; **tout le reste du dépôt part**.
  Doublons **intra-lot** : la première occurrence est gardée, les suivantes
  ignorées. Les ignorés sont **rapportés** (nom du fichier, SHA-256, id et
  titre du document existant) et affichés en avertissement dans l'UI.
- Limite : **1000 fichiers par dépôt** (défaut, configurable
  `GED_MAX_FILES_PER_UPLOAD`) ; le front **découpe automatiquement** en
  sous-lots (≤ 100 fichiers ET ≤ 500 Mo par requête — la limite nginx 1 Go
  et le cap 50 Mo/fichier restent inchangés), envoi **séquentiel** avec
  progression (« Lot 2/10 — 145 fichiers déposés »).
- Réponse 201 redessinée (consommateurs = uniquement notre front, même
  release) : `{"items": [...créés...], "skipped": [{filename, sha256,
  reason, existing_document_id, existing_titre}...]}` — `reason` ∈
  `duplicate_existing` (id + titre du doc existant renseignés) /
  `duplicate_in_batch` (id + titre null : le jumeau est un fichier de ce
  dépôt).

## Non-goals / anti-goals

- Pas de re-déduction de type par le backend sur les fichiers ignorés
  (le type_ids du lot est aligné sur les fichiers **non ignorés**).
- Pas de supersession (remplacer un doc existant par une nouvelle version) :
  un contenu identique est ignoré, point — la mise à jour reste l'édition.
- Pas de changement au worker ni à la file (l'asynchronisme existe déjà) ;
  pas de parallélisation du traitement.
- Pas de miniature/aperçu de masse, pas de ZIP (dépôt fichier par fichier).
- nginx inchangé (`client_max_body_size 1G` suffisant avec le découpage).

## Contraintes

- L'atomicité par requête est conservée : un sous-lot = tout créé ou rien
  (en cas d'erreur 422/500, le sous-lot est refusé, les précédents restent).
- `type_ids` reste aligné sur l'ordre des fichiers **après retrait des
  ignorés** (l'alignement est reconstruit côté backend).
- Limites client-side = miroir des défauts backend (convention
  `DocumentUpload.jsx`).
- Front : tokens/classes HUBCSS, Lucide + `hub-icon`, pas d'emoji,
  `npm run build` + `npm run lint:classes` verts.
- Migrations : AUCUNE (aucun schéma changé).
- Tests : wiremock/DB réelle, miroir des patterns existants
  (`test_type_optional.rs`, `test_ai_admin.rs`).

## Approches (décisions + rejetées)

1. **Doublons = ignorés, périmètre GLOBAL** (choix utilisateur : contenu
   identique = même document, où qu'il soit). Rejeté : périmètre par
   dossier (un formulaire standard identique pour deux clients serait
   déposé deux fois) ; aucun dédoublonnage (redondance intra-dossier).
2. **Découpage côté front** (≤ 100 fichiers / ≤ 500 Mo par requête,
   séquentiel, progression) — Rejeté : une seule requête de 1000 fichiers
   (corps jusqu'à plusieurs Go > limite nginx, timeout navigateur, pas de
   progression) ; découpage côté backend (complexité d'état serveur pour
   rien, le front connaît déjà les tailles).
3. **Réponse 201 en enveloppe** `{"items", "skipped"}` — Rejeté : garder
   le tableau nu et ignorer en silence (l'admin ne saurait pas que des
   fichiers ont été jetés — perte d'information inacceptable) ; réponse
   207 multi-status (non standard chez nos clients HTTP).
4. **Soft-deleted n'ignorent pas** : le contrôle de doublon garde
   `deleted_at IS NULL` — un contenu dont la copie a été purgée RGPD se
   redépose normalement (comportement existant conservé).

## Le decided-how

- **Backend** (`upload_documents`, documents.rs) :
  - **Marquage AVANT les validations de type** *(ruling builder-check Q1 :
    un fichier ignoré ne sera jamais déposé — valider SON type ne servirait
    qu'à bloquer un sous-lot pour rien ; le fail-closed est préservé pour
    ce qui est réellement déposé ; le sha256 est déjà connu à la fin du
    streaming, avant l'étape 4)* ;
  - **Marquage en une passe, conservés d'abord** *(ruling builder-check
    Q2/Q3)* : pour chaque fichier dans l'ordre — (1) hash déjà dans
    l'ensemble des fichiers CONSERVÉS → `skipped` `duplicate_in_batch`
    (existing_* null) ; (2) hash présent en base (vivants) → `skipped`
    `duplicate_existing` (id + titre du doc existant) ; (3) sinon conservé
    + hash ajouté à l'ensemble. Le jumeau d'un fichier lui-même ignoré
    retombe donc sur `duplicate_existing` ;
  - Les validations suivantes (404 type introuvable, 422 cohérence
    applies_to, 403 domaine, construction `per_file_types`) s'appliquent
    aux fichiers conservés uniquement, `type_ids` reconstruit aligné sur
    les conservés ;
  - Les fichiers non ignorés suivent le flux EXACT actuel (rename,
    INSERT, events, réponse 201) ; les temporaires des ignorés sont
    supprimés (pas de rename, pas d'INSERT) ;
  - 201 : `{"items": [créés], "skipped": [{filename, sha256, reason,
    existing_document_id, existing_titre}]}` — 422 inchangés (taille,
    nombre, type invalide sur fichier conservé…) ; un lot 100 % ignoré →
    201 avec `items: []` + `skipped` renseigné ;
  - Défaut `GED_MAX_FILES_PER_UPLOAD` : 10 → **1000** (`settings.rs`,
    `.env.example`, docker-compose des deux services) ; les .env existants
    avec 10 explicite doivent être montés à 1000 (note release).
- **Frontend** (`DocumentUpload.jsx`, `useDocumentUpload.js`) :
  - `MAX_FILES` 10 → **1000** ; texte de la zone de dépôt mis à jour ;
  - `submit` : découpage `buildBatches(files)` → groupes ≤ 100 fichiers et
    ≤ 500 Mo cumulés ; envoi **séquentiel** (`for` + await) — **un seul
    sous-lot en vol à la fois** (anti-saturation : aucun parallélisme,
    le traitement aval reste borné par la file du worker et sa
    concurrence existante), accumule
    `created` et `skipped` ; progression affichée (« Lot 2/10 — 145
    fichiers déposés ») ; échec d'un sous-lot → erreur affichée, les
    sous-lots suivants stoppés (l'utilisateur relance — les doublons
    désormais ignorés rendent la relance sûre) ;
  - Avertissement final : **chaque fichier ignoré est listé avec le
    doublon détecté** (titre du document existant) et un bouton
    « Visualiser » qui ouvre ce document existant dans le viewer embarqué
    (ferme le dialogue de dépôt) — l'utilisateur peut comparer avant de
    décider ; via `hub-alert-warning` ;
  - `type_ids` par sous-lot = entrées des fichiers du sous-lot (map
    fileTypes existante).
- **Tests** : doublon existant → 201 + items créés + skipped renseigné
  (et l'existant intact) ; doublon intra-lot → premier gardé, second
  ignoré ; lot 100 % doublon → 201 `items: []` ; type_ids aligné après
  retrait ; limite 1000 (422 à 1001) ; soft-deleted n'ignore pas ; les
  anciens tests 409 dédoublonnage réécrits en sémantique skip.

## Laissé au builder

- Placement exact du marquage skip dans le flux streaming/validate/rename
  (le hash est déjà calculé au streaming) ; message d'avertissement front
  (listing complet vs compte + détails) ; helpers de découpage ; ordre des
  tests ; `verify-feature` final (dépôt de masse réel sur la stack, ~50
  fichiers).
