-- ged-am : champ affiché en liste (design 2026-12-14-preview-key) — l'admin
-- choisit, dans la modale du type, quel champ suggéré (meta_schema) est
-- affiché en mini-fiche dans la colonne MÉTADONNÉES de la liste.
--
-- Migration ADDITIVE : `preview_key` NULL = comportement Auto (premier
-- champ utile du meta_schema, comportement historique). La clé est
-- validée applicativement (elle doit appartenir au meta_schema du type,
-- 422 sinon) ; reset-meta la met à NULL si la base par défaut ne la
-- contient plus (défense en profondeur côté code).

ALTER TABLE document_types ADD COLUMN IF NOT EXISTS preview_key TEXT;
