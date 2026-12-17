# Design — IA au dépôt, phase 1 : sans court-circuit, échecs visibles, opt-out sans détection

Date : 2026-12-17 · Branche : `feat/ia-depot-phase1` · Statut : en attente d'approbation

## Intent et pourquoi

Au dépôt d'un document, la chaîne IA (classification doc-ia → métadonnées → identité) est
court-circuitée quand l'extraction texte locale échoue (`pdftotext` code 1 sur des PDF
tronqués : « Couldn't find trailer ») — alors que doc-ia fait sa propre extraction
OCR/vision **sur le fichier** et réussit souvent là où `pdftotext` échoue. Constaté en
prod : 9 documents récents (13–16/12) restés sans type ni métadonnées pour cette seule
raison, sans aucun signal visible côté UI.

Trois objectifs (choisis avec l'utilisateur) :

1. **Lever le court-circuit** : un échec d'extraction locale ne doit plus empêcher la
   détection IA.
2. **Rendre les échecs IA visibles** : un échec de classification doit se voir dans la
   liste (aujourd'hui seul `meta_failed` est signalé, pas `classify`).
3. **Opt-out par dépôt** : pouvoir déposer « sans détection » — case à cocher dans la
   fenêtre de dépôt + champ API, pour préparer le flux M2M de phase 2 (l'app déposante
   choisira avec le même champ).

## Décisions déjà prises (conversation 2026-12-17)

- **Ordre** : phase 1 maintenant ; le flux M2M (dépôt par une app + callback des
  résultats) fera l'objet d'un design séparé ensuite.
- **Sémantique de l'opt-out = aucune écriture automatique** : saute classification,
  métadonnées IA et rattachement identité. Le document reste exactement tel que déposé.
  OCR/recherche conservés. La relance manuelle manager (« Détecter par l'IA ») reste
  possible et n'est **pas** bloquée par l'opt-out.
- **Localisation du choix = case à cocher + champ API** : case « Détection IA » cochée
  par défaut au niveau du lot dans la fenêtre de dépôt ; champ multipart `ai_detect`
  (défaut `true`) sur `POST /api/documents`.

## Approches considérées

1. **(RETENU) Bascule IA dès le premier échec d'extraction, sans retries.** Décision
   utilisateur 2026-12-17 : « inutile de faire 3 tries, attendre simplement que l'IA
   soit disponible avant d'envoyer le doc, next au premier fail ». L'extraction locale
   tente **une seule fois** ; au premier échec, on bascule vers la chaîne IA : attendre
   la disponibilité doc-ia (borne configurable), envoi **unique** du fichier, et au
   premier échec → événement visible puis on passe à la suite. Compromis accepté : une
   panne transitoire d'extraction ne sera plus retentée côté local — mais elle est
   précisément le cas où doc-ia (OCR/vision) a le plus de chances de réussir.
2. **(ÉCARTÉ) Classifier systématiquement dès le dépôt, en parallèle de l'extraction.**
   Doublerait l'envoi du fichier à doc-ia pour tous les documents, coût et latence
   inutiles alors que l'extraction locale réussit dans la grande majorité des cas ; et
   une course type_id entre les deux chemins.
3. **(ÉCARTÉ) Statu quo (l'IA exige une extraction locale réussie).** C'est précisément
   le bug : des PDF lisibles par la vision restent sans suggestion.

## Design

### Backend

1. **`process_extract` (backend/src/worker.rs)** — extraire la « chaîne IA » (classify →
   meta → identity → sync) dans une fonction partagée, appelée :
   - depuis le chemin succès d'extraction (comportement inchangé) ;
   - depuis le chemin **premier échec** d'extraction : plus de boucle de retries sur le
     job `extract` (décision utilisateur) — on pose `search_status='failed'`, puis on
     enchaîne : classification doc-ia si éligible (IA ON, sans type, première tentative,
     pas d'opt-out), `meta` si éligible (classifié OU déjà typé — `extract_meta` envoie
     le fichier, aucune dépendance au texte local, vérifié ai.rs:237-260), **pas** de
     job `identity` (scan local, sans texte il ne peut pas tourner), enqueue `sync`
     pour que le document reste retrouvable par titre.
   - **Attente de disponibilité doc-ia** : avant chaque envoi (classify ou meta),
     sonder `get_models` (probe santé courte) en boucle bornée jusqu'à échéance de
     `GED_AI_TIMEOUT_MS` (knob existant, défaut prod 180 s) ; IA joignable → envoi
     **unique** ; IA toujours absente à l'échéance ou échec de l'envoi → event
     `classify_failed` / `meta_failed` et on passe à la suite (aucun retry job).
   - Les retries du job `sync` (Meili) restent inchangés — hors périmètre de la
     décision, utiles en cas de redémarrage Meili.
2. **Opt-out** :
   - Migration : `ALTER TABLE documents ADD COLUMN ai_opt_out BOOLEAN NOT NULL DEFAULT FALSE`.
   - `POST /api/documents` : champ multipart optionnel `ai_detect` (`"true"`/`"false"`,
     défaut `"true"`, appliqué au lot entier) → `ai_opt_out = !ai_detect` à l'INSERT.
   - `document_item_json` (shape API) : exposer `aiOptOut`.
   - Worker : si `ai_opt_out` → skip classify / meta / identity (extraction + sync
     conservés ; le chemin « échec extraction → IA » non pris non plus).
   - `process_classify` (relance manuelle) : **pas** de garde sur l'opt-out.
3. **Visibilité des échecs** :
   - Nouvel event `classify_failed` écrit quand `classify_document` rend `false` suite à
     une panne doc-ia (miroir de `meta_failed`, ai.rs:357-370) — élargir le CHECK/type
     d'events si contrainte en base (miroir migration 019).
   - `GET /api/documents/ai-progress` (documents.rs:1938-2019) : exposer les échecs
     récents `classify_failed` à côté des `meta_failed` (même structure, clé dédiée ou
     fusion — arbitrage builder, compat front d'abord).
   - Note RGPD/perf : rien de nouveau persisté côté contenu ; uniquement des événements.

### Frontend

4. **`DocumentUpload.jsx`** : case à cocher « Détection IA » (défaut cochée) au niveau du
   lot, près du sélecteur de type ; envoyée comme champ `ai_detect` dans chaque sous-lot.
5. **`useAiProgress.js` / `aiLive.js` / `DocumentsTable.jsx`** : traiter
   `classify_failed` comme un échec visible — indicateur statique « Détection IA
   indisponible » sur les documents surveillés (réutiliser la formulation/bandeau
   existant de `DocumentMetaPanel` pour `meta_failed` ; pas d'animation).
6. **`DocumentMetaPanel.jsx`** : mention discrète « Détection IA désactivée au dépôt »
   quand `aiOptOut` (explique l'absence de suggestion ✦).

## Goals / Non-goals

- **Goals** : plus de documents sans suggestion pour cause de PDF « pdftotext-hostile » ;
  échecs IA visibles ; choix de dépôt sans détection, prêt pour l'API M2M de phase 2.
- **Non-goals** : flux M2M entrant + callback résultats (phase 2, design séparé) ;
  re-classement automatique rétroactif (le bouton manager reste la seule relance) ;
  persistance de scores/confiance doc-ia ; changement du contrat OCR/recherche.

## Ce qui reste au builder (moi)

- Point exact de branchement dans `process_extract` (sortie du `match extract_text` en
  erreur) et signature de la fonction chaîne IA partagée ; suppression propre des
  retries du job `extract` sans casser `fail_job` (utilisé par `sync`).
- Boucle d'attente de disponibilité doc-ia (réutiliser `get_models`, intervalle 2 s,
  borne `GED_AI_TIMEOUT_MS`).
- Forme exacte de la réponse `/ai-progress` pour `classify_failed` (compat front).
- Numéro de migration, wording exact des indicateurs, event CHECK éventuel.
