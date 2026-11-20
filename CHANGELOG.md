# Changelog - GED Aide à Domicile

Historique des modifications de l'application.

Format basé sur [Keep a Changelog](https://keepachangelog.com/fr/1.0.0/),
et ce projet adhère au [Semantic Versioning](https://semver.org/lang/fr/).

---

## [0.1.0] - 20 novembre 2026

### ⚡ Création

- App fine générée par INITIALISE v2 — backend Rust (hub-client embarqué,
  parité socle 2.38.0, cf. HUBsocle/docs/REFERENCE-APP-FINE.md).
- CRUD `/api/items` sur table `app_items` (id uuid4, `name`, owner,
  created_at) : 4 endpoints owner-cloisonnés (POST / GET liste / GET {id} /
  DELETE), `require_role("user")` partout, sans PUT ; liste = tableau nu
  ordonné created_at DESC.
- Garde métier `ITEMS_MAX_NAME_LENGTH` via Config (-> 422 « Nom trop
  long : n caractères (maximum m) »).
- Tests backend : miroir canari dans HUBsocle/rust/app-skeleton + suite
  de contrat backend-agnostique (HUBsocle/tests/contract) — non embarqués
  dans l'app générée.
