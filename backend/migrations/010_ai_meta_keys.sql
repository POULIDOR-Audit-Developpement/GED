-- 010_ai_meta_keys — suivi d'origine IA par champ (design
-- 2026-11-30-ged-meta-panel-indexation) : tableau des clés écrites par le
-- job IA `meta` (["titre", "date_debut", "date_fin", <clés metadata>]).
-- Additive : NOT NULL DEFAULT '[]' (aucun backfill implicite).
ALTER TABLE documents ADD COLUMN ai_meta_keys JSONB NOT NULL DEFAULT '[]';

-- Backfill : sous ai_meta_suggested=true, seule l'IA a écrit (toute modif
-- humaine fait tomber le flag, miroir update_document). "titre" UNIQUEMENT
-- si titre <> filename : la garde IA (AND titre = filename) prouve qu'elle
-- n'a jamais écrit un titre égal au filename (revue builder Q3 — le
-- marquer serait un badge faux sur tout le corpus). Dates si non NULL ;
-- clés de metadata toutes marquées (le JSON n'a pu venir que de l'IA sous
-- le flag). Documents sans flag → '[]' (défaut).
UPDATE documents SET ai_meta_keys =
    (CASE WHEN titre <> filename THEN '["titre"]'::jsonb ELSE '[]'::jsonb END)
  || (CASE WHEN date_debut IS NOT NULL THEN '["date_debut"]'::jsonb ELSE '[]'::jsonb END)
  || (CASE WHEN date_fin IS NOT NULL THEN '["date_fin"]'::jsonb ELSE '[]'::jsonb END)
  || COALESCE(
       (SELECT jsonb_agg(to_jsonb(k))
        FROM jsonb_object_keys(COALESCE(metadata, '{}'::jsonb)) AS t(k)),
       '[]'::jsonb)
WHERE ai_meta_suggested;
