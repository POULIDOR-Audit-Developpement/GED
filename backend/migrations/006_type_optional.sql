-- ged-am : type de document OPTIONNEL (design 2026-11-29-ged-generalisation) —
-- migration ADDITIVE, idempotente (conventions socle).
-- 1) FK nullable : un document peut être déposé sans type.
ALTER TABLE documents ALTER COLUMN type_id DROP NOT NULL;

-- 2) Catalogue élargi (seed idempotent, UUIDs figés).
INSERT INTO document_types (id, code, libelle, applies_to, sort_order)
VALUES
    ('85b08343-8246-4b7a-a371-a4559e5b5e82', 'facture',          'Facture',             'both',    5),
    ('1f35acf6-454d-48b5-83cd-457386936915', 'devis',            'Devis',               'both',    6),
    ('3af2f89d-f65e-4390-9f85-d2158290e03d', 'attestation',      'Attestation',         'both',    7),
    ('20765de9-8f07-4dc3-b91e-90a311edf334', 'bulletin_salaire', 'Bulletin de salaire', 'salarie', 8),
    ('8b0f05e2-e3b1-498e-9184-4a6372408969', 'certificat',       'Certificat',          'both',    9),
    ('328a9ca1-60ed-4e40-afbf-af3c60e43cc4', 'piece_identite',   'Pièce d''identité',   'both',    10),
    ('5828c339-74e1-445c-8c03-1361ca041031', 'rib',              'RIB',                 'both',    11),
    ('7df7fdec-2de2-49fe-8fb3-7590044861e3', 'courrier',         'Courrier',            'both',    12),
    ('c9321a0a-5d0f-448e-b3a7-2b418f854f51', 'assurance',        'Assurance',           'both',    13),
    ('1d3299f8-58f6-4770-b0e7-44e86ce77c6e', 'autre',            'Autre',               'both',    14)
ON CONFLICT (code) DO NOTHING;

-- 3) Domaines/rétentions par défaut (éditables admin ; NULL = jamais purgée).
UPDATE document_types SET domain='both', retention_years=10 WHERE code='facture';
UPDATE document_types SET domain='rh',   retention_years=5  WHERE code='bulletin_salaire';
UPDATE document_types SET domain='both', retention_years=NULL WHERE code IN
    ('devis','attestation','certificat','piece_identite','rib','courrier','assurance','autre');
