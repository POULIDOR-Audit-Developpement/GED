# Design — Lecture unique : le texte doc-ia alimente la recherche, tesseract en fallback

Date : 2026-12-20 · Dépôt : ged-am · Statut : en attente d'approbation
Prérequis : phase 1 (0.30.0) et phase 2 (0.31.0) en prod.

## Intent et pourquoi (mesuré)

Chaîne actuelle par document **scanné** (mesures base réelle) :

| Maillon | Durée mesurée |
|---|---|
| extract : OCR local (pdftotext < 20 car. → pdftoppm + tesseract) | **60-77 s** |
| classify : vision doc-ia (le FICHIER est envoyé, doc-ia extrait LUI-MÊME) | 57-69 s |
| meta : doc-ia | 6-24 s |
| identity + sync | < 2 s |

**Le document est lu DEUX fois** : une fois localement (tesseract, pour la
recherche), une fois par doc-ia (vision, pour le typage). Le texte extrait par
doc-ia (`result.text`) est **reçu puis jeté** (`ai.rs:217-221` — choix RGPD
phase 1 limité à `ai_suggestions`).

**Objectif** : une seule lecture par document. Le texte doc-ia alimente
`text_content` (la recherche) — **tesseract disparaît du chemin nominal**.
Gain attendu : scannés ~2-3 min → ~30 s-1 min. Les PDF numériques (pdftotext
rapide) gardent leur chemin local (~15-30 s, doc-ia non sollicité pour le
texte).

**Bonus** : les documents « pivot » (PDF corrompus, phase 1) deviennent
**cherchables** — leur texte doc-ia (vision) alimentera aussi `text_content`,
là où pdftotext échouait.

## Principe RGPD (explicité — évolution du choix phase 1)

`text_content` = contenu documentaire, stocké dans `documents`, purgé avec le
document (sweep RGPD, mêmes durées de rétention). Le texte doc-ia y entre à
ce titre — **même classe de données que l'OCR local actuel**. Ce qui NE change
PAS : `ai_suggestions` continue de stocker la réponse doc-ia **sans le champ
`text`** (migration 012, `ai.rs` inchangé sur ce point) ; le texte n'est jamais
exposé par l'API (déjà le cas).

## Décisions structurantes (proposées, à approuver)

1. **pdftotext seul dans `extract`** : le job `extract` n'exécute JAMAIS
   tesseract. `pdftotext` seul (quelques secondes) → texte ≥ 20 car. → chemin
   numérique inchangé (texte local, chaîne actuelle).
2. **Scan détecté (texte < 20 car.) + IA sollicitable** → **pas d'OCR** :
   `search_status` reste `pending`, la chaîne IA part (classify/meta comme
   aujourd'hui), et **le premier résultat doc-ia portant `result.text` écrit
   `text_content` + `search_status='indexed'`** (garde
   `AND text_content IS NULL` — anti-course entre classify et meta).
3. **Fallback tesseract** (conservé, mais en filet) :
   - IA désactivée / opt-out / doc-ia injoignable (wait épuisé) → OCR local
     immédiat (comportement actuel — les déploiements sans IA restent
     recherchables) ;
   - résultat doc-ia sans texte exploitable (< 20 car. aussi) → OCR local à
     ce moment (une seule tentative).
4. **Pivot (PDF corrompu)** : inchangé dans son déclenchement ; **en plus**,
   le texte doc-ia alimente désormais `text_content` (documents corrompus
   cherchables si doc-ia les lit).
5. **`identity` et `sync` suivent le texte** : enfilés par extract quand le
   texte local est écrit (chemin numérique), et par le job qui vient d'écrire
   le texte doc-ia (classify/meta) sinon — identity exige `text_content`
   (`identity.rs:235`), sync indexe le texte : les deux doivent venir APRÈS
   l'écriture du texte. `notify` (phase 2) : enfilage inchangé (par méta) —
   le payload porte l'identité telle que connue (déjà documenté).
6. **Relance manuelle** (`classify`/`meta` via POST /analyze) : les mêmes
   écritures gardées `AND text_content IS NULL` s'appliquent — un réindex
   manuel sur un document déjà indexé ne réécrit pas le texte.

## Ce qui ne change pas

- `extraction.rs` : `pdftotext` et le seuil `SCAN_TEXT_THRESHOLD=20` restent
  (le seuil devient le **detecteur de scan** au lieu du déclencheur OCR) ;
  `tesseract`/`ocr_pdf` conservés en fallback (code existant).
- Les gardes d'écriture IA (type/métadonnées/identité jamais écrasés) —
  phase 1.
- `wait_for_docia` + envoi unique + `notify`/outbox — phases 1-2.
- Le RGPD sweep, Meili, la shape API.

## Points d'ancrage (recon 2026-12-20)

- `extraction.rs:32,55-62` : seuil + branche OCR (à scinder : `extract_text`
  garde pdftotext ; une nouvelle fn `ocr_fallback(path, settings)` enveloppe
  l'OCR actuel pour le fallback).
- `worker.rs:718` (texte local → indexed), `:806` (skipped), branches
  success/pivot (lecture unique à intégrer).
- `ai.rs:217-221,559` : `result.text` disponible dans les deux analyses
  (classify ET meta) — écrire `text_content` là, puis enfiler
  identity/sync si écriture (et l'écrire AVANT d'enfiler `sync`).
- `identity.rs:235` : identique (lit `text_content`).

## Goals / Non-goals

- **Goals** : une seule lecture par document ; scans ~30 s-1 min ; documents
  corrompus cherchables ; OCR = filet (IA off/opt-out/doc-ia muet/texte vide).
- **Non-goals** : tout changement contractuel doc-ia (le texte est déjà dans
  la réponse v0.4) ; GPU/keep_alive côté doc-ia (réglage opérationnel
  séparé) ; parallélisation meta ; changement de la shape API.

## Tests prévus (aperçu — plan détaillé ensuite)

- PDF numérique (texte ≥ 20 car.) → chemin local inchangé (identity+sync par
  extract, pas d'appel doc-ia pour le texte).
- Scan simulé (pdf sans couche texte) + IA ON → **aucun tesseract** (vérifier
  `ocr_pdf` non appelé / subprocess absent), `search_status` reste pending
  puis indexed avec le TEXTE DOC-IA après classification ; identity+sync
  enfilés APRÈS l'écriture.
- Scan + IA OFF → fallback OCR réel → indexed (tesseract local, lent mais
  présent sur l'hôte de test).
- Pivot PDF corrompu + doc-ia renvoie texte → texte écrit + indexed.
- Résultat doc-ia sans texte exploitable → fallback OCR une fois.

## Ce qui reste au builder (moi)

- Découpage exact `extraction.rs` (fn OCR fallback), séquencement précis des
  enfilements identity/sync/notify dans les jobs classify/meta (courses :
  garder les INSERT best-effort + guards existants).
- Comment simuler un « scan » en test (minimal_pdf sans objet /Contents
  texte → pdftotext renvoie < 20 car., exit 0 — à valider sur l'hôte).
- Wording des events éventuels (aucun nouveau état `search_status` prévu —
  `pending` réutilisé).
