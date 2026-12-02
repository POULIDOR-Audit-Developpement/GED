# Design — Fiche personne + onglet consultation + seuils de rôles configurables

**Date** : 2026-12-02 · **Statut** : direction validée en session (maquette + 2 rounds de choix) · **Branche** : `feat/fiche-personne`
**Prérequis** : s'appuie sur v0.23.0 (identités locales `persons`, socle `ext_*`, job `identity`).

## 1. Intention et pourquoi

Demande initiale : « consulter facilement notre liste de clients ou de salariés » et « visionner
tous les documents qui lui appartiennent ». Aujourd'hui : la liste des personnes est dans
Admin → Personnes (admin seulement, vue de gestion sans lien vers les documents) et la vue
Documents ne permet plus de filtrer par fiche précise (ext_id retiré de l'UI, Task 9 du
29/11) — alors que l'API le supporte (`GET /api/documents?ext_id=&ext_kind=`, testé).

Décisions utilisateur (maquette + ajustements) :
- **Fiche dédiée, variante « bandeau + tableau plein largeur »** (maquette approuvée)
- Entrée principale : **résultats de recherche d'identité** (PersonSearchField) → chip « fiche »
- **Consultation ouverte à tout utilisateur habilité** (rh/médico-social), pas seulement MANAGER
- **4 seuils de rôles configurables dans l'UI des settings** par l'admin : lookup / dépôt /
  édition / CRUD persons — défauts : lookup=USER, dépôt=USER, édition=MANAGER,
  CRUD persons=MANAGER (CRUD **pas de changement** vs aujourd'hui ; lookup et dépôt abaissés)

## 2. Goals / non-goals / anti-goals

**Goals**
- Onglet « Personnes » de premier niveau (consultation, tous utilisateurs authentifiés)
- Fiche personne : bandeau identité + méta + documents rattachés filtrés **serveur** par `ext_id`
- Dépôt de documents depuis la fiche (si le seuil « dépôt » le permet)
- Seuils de rôles runtime (DB) + section Paramètres dans l'Admin, édition par l'admin

**Non-goals**
- Pas de fusion de fiches, pas de champs supplémentaires sur `persons` (ville/tél. etc.)
- Pas de refonte de la vue Documents (la recherche `q` et les badges restent tels quels)
- Pas de domaines sur `persons` (les documents restent filtrés par habilitations ; la fiche
  expose identité + dossier à tout utilisateur habilité — arbitrage utilisateur 02/12)

**Anti-goals**
- Toute voie de contournement du fail-closed domaine sur les DOCUMENTS (le filtre serveur
  `ensure_document_allowed` reste la seule source de vérité sur le contenu)
- Seuils codés en dur dans le front (le front reflète ce que le serveur décide ; erreurs 403
  affichées banalement)

## 3. Contraintes

- Template Rust/Axum + sqlx, React + socle `@poulidor/hub-socle`, conventions classes réelles
  de l'app (`hub-table--compact`, `hub-badge--pill`, `hub-button-*`), tokens `--hub-*`,
  Lucide `hub-icon`, zéro emoji.
- 401/403 byte-exact hub-client inchangés ; erreurs métier `detail_response` français.
- Habilitations domaine : `ensure_document_allowed` reste LE filtre des documents (fail-closed,
  `user_domains`), quel que soit le seuil de rôle.
- Les seuils sont des **rôles minimum** (`viewer|user|manager|admin`) résolus **au runtime**
  depuis la DB (1 ligne key-value, lecture par requête — volume négligeable ; cache court
  30 s autorisé si besoin de perf, arbitrage builder).

## 4. Approches considérées

| Approche | Verdict |
|---|---|
| **A. Seuils runtime en DB + section Paramètres admin + fiche/onglet** | **Retenue** (demande explicite : « modifier ces 4 choses dans nos settings via l'ui »). |
| B. Seuils en variables d'env (comme `GED_AI_ENABLED`) | Rejetée : pas modifiable via l'UI, redémarre l'app. |
| C. Rôles codés en dur avec les nouveaux défauts (pas de settings) | Rejetée : l'utilisateur veut la configurabilité. |

## 5. Décisions de conception

### 5.1 Seuils de rôles (migration + stockage + API)

- **Migration `018_person_features.sql`** : table `role_thresholds` (clé/valeur) —
  `CREATE TABLE IF NOT EXISTS role_thresholds (key TEXT PRIMARY KEY, min_role TEXT NOT NULL)`,
  seed des 4 lignes par défaut : `persons_lookup=user`, `documents_upload=user`,
  `documents_edit=manager`, `persons_crud=manager`. (Les opérations hors périmètre gardent
  leurs gates hub-client actuels.)
- **Lecture** : helper `backend/src/settings.rs` (ou module dédié `thresholds.rs` — arbitrage
  builder) `pub async fn min_role(pool, key) -> RoleLevel` : lit `role_thresholds`, défaut
  = seed si ligne absente, valeur inconnue → défaut + warn.
- **API admin** : `GET /api/admin/thresholds` (liste 4 clés + valeur effective + défauts) et
  `PUT /api/admin/thresholds/{key}` body `{min_role}` (ADMIN, validation enum rôle,
  `viewer|user|manager|admin`) → 200 valeur appliquée ; clé inconnue → 404 ; rôle inconnu → 422.
- **Gates modifiés** (les rôles hub-client restent la base hiérarchique — un rôle ≥ seuil passe) :
  - `GET /api/persons/lookup` : gate dynamique seuil `persons_lookup` (défaut USER)
  - `POST /api/documents` (dépôt) : gate dynamique `documents_upload` (défaut USER)
  - `PUT /api/documents/{id}` (édition/rattachement) : gate dynamique `documents_edit` (défaut
    MANAGER) — **DELETE document et analyze/reindex restent MANAGER** (hors périmètre)
  - `POST/PUT/DELETE /api/persons` : gate dynamique `persons_crud` (défaut MANAGER)
  - Habilitations domaine : **inchangées** et systématiques sur le contenu des documents.
- **Rulings builder check (02/12, liants)** :
  - **Dépôt sans habilitation** : un déposant non-bypass aux habilitations VIDES ne peut rien
    déposer — 403 « Domaine non habilité » **même sans type** (garde ajoutée dans
    `upload_documents` ; cohérent avec la philosophie fail-closed : ne voit rien → ne dépose
    rien). Les tests `test_domain_scope.rs:404-412` et `test_documents.rs:297-311` se
    réécrivent vers les nouveaux défauts.
  - **PATCH status suit le seuil dynamique `documents_edit`** (marquer actif/archivé = édition
    de document) ; DELETE document, analyze et reindex restent MANAGER fixes.
  - **`notes` dans GET /api/persons/{id} : omises (absentes du payload) si le rôle de
    l'appelant est < seuil `persons_crud`** (par défaut MANAGER) — texte libre potentiellement
    sensible, cohérent avec l'arbitrage « la fiche expose identité + dossier ». Le bandeau
    front affiche la chip notes seulement si présente.
  - **Gate dynamique sans cache** : lecture 1-ligne PK par requête gate (négligeable), test
    « seuil modifié → effet immédiat » trivialement déterministe. Format 403 byte-exact
    répliqué in-handler au-dessus d'un `route_layer` VIEWER (authentification), épinglé par test.
  - **Chips méta** : total exact via `GET /api/documents/stats` (partage `build_documents_filters`,
    ext_id compris, habilitations appliquées) ; « dernier dépôt » = `created_at` du 1er item
    (tri created_at DESC).
  - Correction : le pin du gate lookup vit dans `test_persons_local.rs` (pas
    `test_persons_lookup.rs`, qui n'existe pas sous ce nom).
- **Frontend** : le front ne devine pas les seuils — boutons affichés selon le rôle de
  l'utilisateur comparé au seuil courant si l'info est exposée (option A : `GET /api/admin/thresholds`
  public en lecture simplifiée pour tous — arbitrage builder ; option B : le front tente et
  affiche l'erreur 403 proprement). Les deux acceptables.

### 5.2 Onglet « Personnes » (consultation)

- Nouvel onglet premier niveau dans `App.jsx` (entre Documents et Échéances, libellé
  « Personnes »), visible de tout utilisateur **authentifié** (la recherche est en lecture).
- Vue : champ de recherche (debounce 300 ms, ≥ 2 caractères, même contrat lookup) → liste de
  résultats (nom prénom, pill kind, dossier_ref) → **clic sur un résultat = fiche**.
- État vide / trop court : hints existants (miroir PersonSearchField). Résultats limités au
  cap serveur (50) comme aujourd'hui.

### 5.3 Fiche personne (variante 1 approuvée)

- **Nouveau `GET /api/persons/{id}`** (gate seuil `persons_lookup`) → fiche complète
  (id, kind, nom, prenom, dossierRef, notes, actif, createdAt, updatedAt) ; 404 si absente.
- **Bandeau identité** : initiales (avatar), nom + prénom, pill kind, dossier_ref, statut
  (active/inactive) ; actions **Modifier / Désactiver / Déposer** visibles selon les seuils
  courants (comparaison rôle utilisateur ↔ seuil si l'info est exposée, sinon tentative/403).
- **Chips méta** : dossier, nb documents, dernier dépôt — alimentés par le résultat documents
  (le builder arbitre : `estimatedTotalHits` Meili via la route `search?ext_id=`, ou chips
  retirés si pas de total fiable en keyset).
- **Tableau documents** : `GET /api/documents?ext_id={id}&ext_kind={kind}` (endpoint existant,
  pagination keyset réutilisée) — colonnes miroir DocumentsView (titre, type, période, statut,
  échéance ⚠), filtre local `q` client-side sur la page, habilitations domaine appliquées
  serveur (un manager sans habilitation médicale ne verra pas les docs médicaux de la personne).
- **Déposer pour cette personne** : ouvre `DocumentUpload` pré-rempli avec l'identité
  (miroir du mode version — prop identité existante), visible si seuil dépôt ≤ rôle.
- **Retour** : bouton retour vers la liste de résultats de l'onglet (état de recherche conservé).

### 5.4 Entrées secondaires

- **PersonSearchField** : les résultats de recherche gagnent un chip/bouton « Fiche »
  (ouvre la fiche — navigation même onglet ou nouvelle vue ; arbitrage builder pour le
  mécanisme : route interne App ou state partagé).
- **Admin → Personnes** : inchangé (gestion) + gain optionnel d'un bouton « Fiche » par ligne
  (builder ; non requis).
- **Carte suggestion IA / vue Documents** : hors périmètre (les noms restent du texte dans la
  liste Documents pour l'instant).

### 5.5 Tests

- `test_role_thresholds.rs` : défauts seedés ; PUT admin applique ; 422 rôle inconnu ;
  404 clé inconnue ; lookup à user → 403 pour viewer / 200 pour user ; dépôt user OK avec
  habilitation, 403 sans (fail-closed préservé) ; édition reste manager par défaut ;
  seuil modifié → nouveau comportement immédiat.
- `test_person_detail.rs` : GET fiche 200/404, gate seuil lookup.
- **Nouveau : test keyset + ext_id traversant les pages** (trou confirmé : le filtre ext_id
  n'est exercé qu'en première page ; `test_keyset.rs` ne le combine jamais) avec intersection
  habilitations.
- Adaptation des suites existantes : `test_persons_local.rs` (pin gate lookup vers défauts
  dynamiques), `test_documents.rs:297-311` et `test_domain_scope.rs:404-412` (dépôt user →
  nouveaux défauts + garde sans-habilitation), `test_documents.rs:1646` (PATCH suit le seuil
  edit par défaut manager — inchangé au défaut).
- Frontend : build + lint-classes + parcours manuel controller.

## 6. Laissé au builder

- Emplacement du helper de seuils (settings.rs vs module thresholds.rs) et cache éventuel (30 s
  max) ; exposition ou non des seuils au front (option A lecture publique vs option B 403).
- Chip « Fiche » dans PersonSearchField : mécanisme de navigation (état App vs mini-route).
- Chips nb documents / dernier dépôt : source de total fiable (Meili estimatedTotalHits) ou
  retrait de ces deux chips.
- Wording exact des messages et titres (français, ton de l'app).
- Placement exact de la section Paramètres dans AdminView (nouvel onglet « Paramètres » ou
  section dans un onglet existant — 5 onglets déjà présents).
