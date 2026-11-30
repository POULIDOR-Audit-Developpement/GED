# Design — GED : panneau métadonnées sous la prévisualisation (badges IA par champ, code couleur) + indexation Meilisearch des métadonnées (recherche globale)

Date : 2026-11-30 · Branche : `feat/meta-panel-indexation` · Statut : **approuvé** (utilisateur — choix d'approches, revue builder, revue finale)

> **Amendement post-revue finale (Important 1)** : le §1 du design détaillé
> prévoyait un backfill des clés IA sous `ai_meta_suggested` (avec le
> raffinement `titre <> filename`). La revue a prouvé la prémisse fausse :
> l'**upload est un troisième écrivain** (titre custom/dates/metadata au
> dépôt, écrits avant que le flag existe). Aucune valeur du corpus
> pré-010 n'étant PROUVÉE IA, le backfill est ANNULÉ par la migration 011
> (`ai_meta_keys = '[]'`) — l'anti-goal « jamais de badge IA sur une valeur
> humaine » prime : un faux positif est un mensonge, un faux négatif est
> invisible. Seules les écritures IA post-010 marquent.

## Intention et pourquoi

Deux manques constatés en usage, sur des features IA déjà en place (designs
2026-11-29) :

1. **Les métadonnées extraites par l'IA sont invisibles en consultation.**
   Le job `meta` (titre, dates, champs du `meta_schema`) écrit bien les
   valeurs, mais le seul chemin pour les voir est le dialogue d'édition
   (menu contextuel → « Modifier les métadonnées »). Le clic sur une ligne
   ouvre le viewer (PDF/image) dont la zone sous la prévisualisation est
   vide. Demande : **visualiser les métadonnées sous la prévisualisation**,
   en distinguant ce qui vient de l'IA de ce qui a été saisi par un humain
   (validation utilisateur : **badge par champ, code couleur**).
2. **Les métadonnées ne sont pas cherchables.** `meili_doc_json` ne pousse
   pas `metadata` ; `searchableAttributes` = `titre, filename, person_name,
   text_content`. Une facture dont l'IA a extrait « fournisseur : ACME »
   est introuvable en tapant « ACME ». Validation utilisateur : **recherche
   globale** (pas de facettes/filtres structurés dans cette vague).

## Goals

- **A — Panneau métadonnées (lecture seule)** sous la prévisualisation,
  dans le viewer : titre + dates (fiche) et champs `metadata` avec les
  **libellés du `meta_schema`** du type ; **badge « ✦ IA » par champ** sur
  les valeurs d'origine IA (nouveau suivi par clé), valeurs humaines sans
  badge ; bouton **Modifier** réutilisant le dialogue existant ancré sur la
  section métadonnées (`initialSection="metadata"`, déjà codé) ; état vide
  explicite.
- **B — Indexation Meilisearch** : `metadata` poussé dans le document
  indexé et ajouté aux `searchableAttributes` — taper « ACME » ou
  « FA-2026-042 » trouve la facture. Filtrables inchangés.

## Non-goals / anti-goals

- **Pas de filtres/facettes structurés** (choix utilisateur : recherche
  globale ; reporté à une vague ultérieure si besoin).
- **Pas d'édition depuis le panneau** : lecture seule, le bouton Modifier
  ouvre le dialogue existant (une seule voie d'écriture conservée).
- **Pas de sémantique sélective d'indexation** (pas de « n'indexer que les
  clés marquées ») : `metadata` est indexé en bloc — même niveau
  d'exposition que `text_content`, déjà intégralement indexé.
- **La sémantique du flag `ai_meta_suggested` est inchangée** (flag coarse
  existant, utilisé ailleurs) : le suivi par clé est **additif**.
- Anti-goals : ne **jamais** marquer « IA » une valeur écrite ou modifiée
  par un humain ; ne jamais faire échouer une ingestion/édition pour un
  motif de badge (best-effort absolu, miroir `ai.rs`) ; aucun hex/rgba en
  dur — tokens `--hub-*` uniquement.

## Contraintes (héritées du template et des designs en place)

- Backend Rust (axum/sqlx) — gardes anti-course conservées telles quelles
  (`AND titre = filename`, `AND {column} IS NULL`, `AND metadata IS NOT
  DISTINCT FROM $3`) ; l'IA n'est jamais autorité et ne fait jamais
  échouer un job.
- Front React (TanStack Query) — conventions classes existantes
  (`.data-empty`, badges locaux type `.ged-badge-muted` en tokens) ;
  dark mode automatique via tokens.
- Meilisearch reste un index jetable (PG source de vérité) ; le contrat
  « tout attribut filterable DOIT exister dans le doc poussé » (revue C1)
  s'étend au searchable : l'attribut ajouté aux settings DOIT être présent
  dans `meili_doc_json`.
- Cache/nginx 3 tiers et assets hachés Vite : non concernés (aucun asset
  non haché ajouté).

## Approches

### A — Attribution « origine IA » par champ

| Approche | Résumé | Verdict |
|---|---|---|
| **Chip global** (flag `aiMetaSuggested` existant) | Zéro migration, mais imprécis : dès qu'un humain touche UN champ, tout le panneau perd le chip | Écartée (validation utilisateur : par champ) |
| **Carte d'origine complète** `{clé: "ai"\|"human"}` | Exact au sens strict mais plus lourd (objet à maintenir partout) sans apporter plus d'info que la liste des clés IA | Écartée |
| **Tableau `ai_meta_keys`** (clés d'origine IA) — **retenue** | Colonne JSONB `documents.ai_meta_keys` = `["titre", "date_debut", "date_fin", <clés metadata>]`. Écriture IA : ajout de la clé **dans le même UPDATE gardé** (atomicité gratuite). Édition humaine : retrait ciblé de la clé modifiée | **Retenue** — minimale, exacte au champ près, cohérente avec le modèle de gardes existant |

### B — Indexation des métadonnées

| Approche | Résumé | Verdict |
|---|---|---|
| **Attribut parent `metadata`** — **retenue** | `meili_doc_json` ajoute `"metadata": row.metadata` (objet JSONB) ; `searchableAttributes` += `"metadata"`. Meili aplatit les objets imbriqués (`metadata.fournisseur`…) : **toutes** les valeurs, nombres inclus, deviennent cherchables sans couplage au schéma des types | **Retenue** — aucune migration PG, aucune liste de clés à maintenir |
| Clés aplaties fixes (`meta_fournisseur`, `meta_montant`…) | Nécessiterait de connaitre les clés à l'avance et de retoucher settings à chaque évolution de schéma | Écartée |
| Filtrables + facettes UI (`filterableAttributes` patterns, UI filtres) | Reporté — validation utilisateur : recherche globale seulement | Reporté |

### Consultation du panneau

| Approche | Résumé | Verdict |
|---|---|---|
| Réutiliser l'objet ligne/hit | En mode recherche, les hits Meili ne portent ni `metadata` ni les flags → panneau vide ou faux | Écartée |
| **Fetch systématique `GET /api/documents/{id}`** à l'ouverture du viewer — **retenue** | Endpoint existant (cloisonnement domaine 403 déjà géré), une seule source de vérité, données toujours fraîches ; coût : 1 GET par ouverture | **Retenue** |

## Design détaillé

### Backend — suivi d'origine IA (`ai_meta_keys`)

1. **Migration `010_ai_meta_keys.sql`** (additive) :
   - `ALTER TABLE documents ADD COLUMN ai_meta_keys JSONB NOT NULL DEFAULT '[]' ;`
   - Backfill des documents existants : là où `ai_meta_suggested = true`,
     le flag garantit qu'aucune main humaine n'a touché titre/dates/
     metadata depuis l'IA (seul autre écrivain possible). Marquage
     (revue builder) :
     - `"titre"` **uniquement si `titre <> filename`** — la garde même de
       l'IA (`AND titre = filename`) prouve qu'elle n'a jamais écrit un
       titre égal au filename (défaut d'upload) : le marquer serait un
       badge faux visible sur tout le corpus ;
     - `"date_debut"` / `"date_fin"` si non NULL ;
     - toutes les clés de `metadata` (sous le flag, le JSON n'a pu être
       écrit que par l'IA).
     Partout ailleurs : `'[]'`.
2. **`ai.rs` — `extract_meta`** : chaque écriture gardée qui réussit
   ajoute la/les clés **dans le même UPDATE** (donc atomique avec la
   garde) :
   - titre : `ai_meta_keys = ai_meta_keys || '["titre"]'::jsonb` ;
   - dates : idem avec `"date_debut"` / `"date_fin"` ;
   - metadata : concat du tableau des clés réellement insérées (celles
     absentes du `merged` avant écriture — la boucle existante les connait
     déjà). Un champ `NULL`/vide refusé ne marque rien (il n'a pas été
     écrit).
3. **PUT `/api/documents/{id}`** — éviction ciblée (miroir de la logique
   `ai_meta_suggested`, mais par clé, via dirty-tracking existant) :
   - `input.titre` présent **et** ≠ `row.titre` → retirer `"titre"` ;
   - `input.date_debut` / `input.date_fin` présent **et** ≠ valeur
     courante → retirer la clé correspondante ;
   - `metadata` présent et ≠ stockée → retirer **chaque clé dont la
     valeur a changé ou disparu** (les clés ajoutées par l'humain ne
     touchent rien) ;
   - champ absent de la requête → `ai_meta_keys` inchangé.
   Le flag `ai_meta_suggested` conserve sa logique actuelle (inchangée).
4. **Sérialisation API** : `DocumentRow`/JSON exposé ajoute
   `aiMetaKeys` (tableau de strings).

### Backend — indexation Meili (feature B)

5. **`meili_doc_json`** : ajouter `"metadata": row.metadata` (peut être
   `null` — les documents sans metadata restent poussés, miroir des
   champs optionnels existants).
6. **`ensure_settings`** : `searchableAttributes` devient
   `["titre", "filename", "person_name", "text_content", "metadata"]`.
   Le PATCH settings au boot propage la mise à jour (Meili réindexe en
   tâche interne). Le pin d'intégration `pushed_doc_exposes_all_…` est
   étendu : `metadata` dans le doc poussé ↔ settings (contrat C1).
7. **Sync sur édition humaine** (trou remonté par la revue builder) :
   aujourd'hui `update_document` n'enfile un reindex que sur changement
   de type/identité — une édition humaine des métadonnées laisserait
   Meili sur des valeurs périmées (« ACME saisi » introuvable, sans rien
   qui l'indique). `update_document` enfile donc un job **`sync`** (pas
   une réextraction — `enqueue_search_reindex` serait surdimensionné)
   quand `titre`, `date_debut`, `date_fin` ou `metadata` changent
   réellement (les dirty-checks existants du flag servent de condition).
   Au passage, cela corrige la désynchronisation préexistante de
   titre/dates. Miroir exact de ce que fait `ai.rs` après écriture.
8. **Hits : cherchable, PAS renvoyé** (revue builder — la v1 du doc se
   fondait sur une lecture fausse de l'existant) : `text_content` est
   déjà exclu de `SEARCH_ATTRIBUTES_TO_RETRIEVE` (garde G2, snippet seul
   dans les hits). `metadata` suit le même contrat : ajouté aux settings
   de recherche, **pas** aux `attributesToRetrieve` (évite +8 Ko × 20
   hits pour un panneau qui lit le détail via GET). Le pin existant sur
   les attributs récupérés reste inchangé.
9. **Rétro-indexation du corpus existant** : les nouveaux dépôts, les
   syncs (IA et humains, cf. 7) et les réindex unitaires (POST
   `/api/documents/{id}/reindex`, manager) re-poussent le doc enrichi ;
   pour le stock existant, l'action reindex par document suffit (pas de
   route de masse nouvelle dans cette vague — reportée si l'usage la
   demande).
10. **Repli SQL dégradé inchangé** (revue builder) : quand Meili est
    indisponible, `q` continue de ne chercher que titre/filename/identité
    — `metadata` n'y est pas ajouté (miroir de `text_content`, déjà
    absent du repli). Limitation documentée en CHANGELOG ; le chip
    « Recherche dégradée » reste l'indicateur visible.
11. **Sécurité** : `metadata` devient cherchable pour tout utilisateur
    habilité — même niveau d'exposition que `text_content` (déjà
    intégralement indexé) ; le cloisonnement domaine reste serveur
    (`search_documents`, inchangé). Aucune donnée nouvelle n'échappe à un
    utilisateur habilité.

### Frontend — panneau sous la prévisualisation (feature A)

12. **`PdfViewer.jsx`** : sous `.ged-viewer-page`, nouveau panneau
   `.ged-meta-panel` (classe locale dans `styles/index.css`, tokens
   `--hub-*`, layout only, dark auto) :
   - **En-tête** : titre « Métadonnées » + bouton `Modifier` (secondary,
     `hub-button`), callback prop vers le dialogue d'édition existant
     (DocumentsView passe déjà `actions.openEdit({…,
     _initialSection: 'metadata'})` — réutilisé tel quel).
   - **Corps** : deux blocs — *Fiche* (titre, date début, date fin) et
     *Champs du type* (clés `metadata` dans l'ordre du `meta_schema` du
     type, libellé du schéma, fallback clé brute pour une clé hors
     schéma). Valeurs en texte simple.
   - **Badge IA par champ** : chip `✦ IA` collé à la valeur quand la clé
     (ou `"titre"`/`"date_debut"`/`"date_fin"`) ∈ `aiMetaKeys` — classe
     locale `.ged-ai-badge` (motif `.ged-badge-muted` : variante locale
     des `hub-badge`, tokens) : fond `--hub-color-primary-soft`, texte
     `--hub-color-primary`. Valeurs humaines : **pas** de badge neutre
     rival — l'absence de chip EST le code couleur (pas de « HUMAIN » en
     dur, moins de bruit visuel ; corrigeable en review).
   - **État vide** : `.data-empty` « Aucune métadonnée extraite » (+ pour
     un doc typé sans schema : « ce type ne définit pas de champs »).
   - **Données** : à l'ouverture du viewer, `GET /api/documents/{id}`
     (useApiQuery activé par doc ouvert) → `metadata`, `aiMetaKeys`,
     `aiMetaSuggested`, type. Libellés du schéma : lookup dans `types`
     déjà chargés (prop existante).
   - Layout : le panneau vit DANS la colonne viewer (split desktop comme
     empilé mobile) ; `max-height` borné + scroll interne pour ne jamais
     déposer la prévisualisation. Aucune animation.
13. **Docs non-viewables** (Office, …) : chemin actuel inchangé (clic →
    dialogue d'édition qui montre déjà les paires metadata).

## Ce qui reste au builder

- Formulation SQL exacte du backfill (formulé en doc : union des clés
  présentes quand `ai_meta_suggested`, titre sous condition
  `titre <> filename`).
- Placement précis du bouton Modifier (toolbar du panneau vs en-tête) —
  en-tête proposé, ajustable en review UI.
- Texte exact des états vides.
- Bouton Modifier gated `canWrite` (même règle que le menu contextuel
  existant) ; refresh du panneau après édition via invalidation de la
  query détail (TanStack) ; prop `types` à faire descendre jusqu'au
  viewer pour les libellés du schéma.
- Découpage commits (suggestion : `feat(ged): ai_meta_keys` →
  `feat(ged): panneau viewer` → `feat(ged): indexation meili metadata` →
  release bump minor 0.16.0 + CHANGELOG, gate `release-on-main` au merge
  étape 4).

## Plan de vérification

- **Rust** : tests d'intégration (pattern wiremock existant) —
  extract_meta marque les clés écrites ; PUT retire exactement les clés
  modifiées humainement (et pas les autres) ; PUT metadata/titre/dates
  enfile un job `sync` ; `meili_doc_json` contient `metadata` ; settings
  PIN searchable inclut `metadata` ; PIN `SEARCH_ATTRIBUTES_TO_RETRIEVE`
  inchangé (metadata non renvoyée dans les hits) ; backfill migration
  vérifié sur fixtures (`ai_meta_suggested` true/false, cas
  `titre = filename` non marqué).
- **App** : `verify-feature` (Makefile app) après chaque tranche UI ;
  parcours manuel : upload facture scan → classification + meta →
  panneau visible sous la preview avec chips IA → édition d'une valeur
  (badge tombe sur cette clé seulement) → recherche « ACME » trouve le
  document.
