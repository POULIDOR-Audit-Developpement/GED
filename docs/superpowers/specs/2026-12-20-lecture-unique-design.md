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

## Décisions structurantes (arbitrées — builder check 2026-12-20 intégré)

1. **pdftotext seul dans `extract`** : le job `extract` n'exécute JAMAIS
   tesseract. `pdftotext` seul (quelques secondes) → texte ≥ 20 car. → chemin
   numérique inchangé (texte local, chaîne actuelle).
2. **Scan détecté (texte < 20 car.) + IA sollicitable** → **pas d'OCR** :
   `search_status` reste `pending`, la chaîne IA part (classify/meta comme
   aujourd'hui), et **chaque résultat doc-ia portant un texte exploitable
   écrit `text_content` + `search_status='indexed'` INDÉPENDAMMENT du succès
   des écritures type/métadonnées** (garde `AND text_content IS NULL` —
   anti-course entre classify et meta). Justification : classify avec code
   hors catalogue ou meta sans champ writable ne doivent PAS priver le
   document de recherchabilité (le texte est du contenu documentaire, pas une
   « analyse » — l'écriture est gardée et sûre pour la relance manuelle).
3. **Fallback tesseract** (conservé, en filet) :
   - **Sonde RAPIDE à l'extract** (1 probe `get_models` timeout 2 s, PAS la
     patience complète — builder check Q1 : évite « attente 60-180 s + OCR »
     pire qu'aujourd'hui) : probe KO → OCR immédiat (comportement actuel,
     ~60 s) ; probe OK → chemin IA (pending), et si doc-ia tombe ENTRE la
     sonde et le job (race rare), le job IA déclenche le fallback OCR après
     épuisement du `wait_for_docia` — via un **helper partagé côté worker**
     (`ocr_fallback_and_finalize`) qui garde la propriété des écritures
     texte (extraction.rs fournit `ocr_fallback`, worker l'appelle) ;
   - résultat doc-ia sans texte exploitable (< 20 car.) → OCR local une fois ;
   - **terminal en double défaillance** (Q3) : scan + doc-ia muet + OCR
     fallback en échec → `search_status='failed'` + `sync` enfilé
     (retrouvable par titre) — `'pending'` n'est JAMAIS un état terminal ;
   - IA désactivée / opt-out → OCR immédiat (comportement actuel).
4. **Pivot (PDF corrompu)** : inchangé — pdftotext a déjà échoué (pas
   d'OCR tenté sur un PDF non parseable, Q4) ; IA ON → doc-ia (et son texte
   alimente `text_content`, documents corrompus cherchables si doc-ia les
   lit) ; IA OFF → `'failed'` + sync par titre (statu quo).
5. **`image/*` suit le chemin scan** (Q5 — scan-like par nature, sans
   seuil) : IA ON → doc-ia seul (pending → texte doc-ia) ; IA OFF →
   tesseract direct (aujourd'hui). `ExtractOutcome` gagne une variante
   `Scan` portant la décision au worker (pdftotext < seuil OU mime image).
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
