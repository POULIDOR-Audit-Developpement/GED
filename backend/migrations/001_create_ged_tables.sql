-- ged-am : schéma GED v1 (spec §4) — persons, document_types, documents,
-- ft_shares + index + seed des 4 types de documents.
-- Appliquée au boot par hub_client::database.apply_migrations (dossiers
-- fusionnés : socle 090+ / app 001-08x, table schema_migrations).
-- Conventions socle : ids VARCHAR(36) (uuid4), TIMESTAMPTZ NOT NULL DEFAULT
-- NOW(), TZ=UTC. Homonymes possibles (aucune unicité nom/prénom — spec §4).

-- === Fiches personnes (clients / salariés) ===
CREATE TABLE IF NOT EXISTS persons (
    id VARCHAR(36) PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('client', 'salarie')),
    nom TEXT NOT NULL,
    prenom TEXT NOT NULL,
    dossier_ref TEXT,
    notes TEXT,
    actif BOOL NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- === Types de documents (paramétrable admin) ===
CREATE TABLE IF NOT EXISTS document_types (
    id VARCHAR(36) PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    libelle TEXT NOT NULL,
    applies_to TEXT NOT NULL CHECK (applies_to IN ('client', 'salarie', 'both')),
    sort_order INT NOT NULL DEFAULT 0,
    actif BOOL NOT NULL DEFAULT true
);

-- === Documents (soft delete : deleted_at, fichier conservé — spec §5) ===
CREATE TABLE IF NOT EXISTS documents (
    id VARCHAR(36) PRIMARY KEY,
    person_id VARCHAR(36) REFERENCES persons(id),
    type_id VARCHAR(36) NOT NULL REFERENCES document_types(id),
    titre TEXT NOT NULL,
    filename TEXT NOT NULL,
    stored_path TEXT NOT NULL UNIQUE,
    mime_type TEXT,
    size_bytes BIGINT NOT NULL,
    sha256 CHAR(64) NOT NULL,
    status TEXT NOT NULL DEFAULT 'actif' CHECK (status IN ('actif', 'archive')),
    date_debut DATE,
    date_fin DATE,
    notes TEXT,
    uploaded_by VARCHAR(100) NOT NULL,
    deleted_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- === Traçabilité des envois externes via FileTransfert (M2M, spec §7) ===
CREATE TABLE IF NOT EXISTS ft_shares (
    id VARCHAR(36) PRIMARY KEY,
    document_id VARCHAR(36) NOT NULL REFERENCES documents(id),
    destination_label TEXT,
    transfer_id VARCHAR(64),
    status VARCHAR(20) NOT NULL,
    shared_by VARCHAR(100) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- === Index (spec §4) ===
CREATE INDEX IF NOT EXISTS idx_documents_person ON documents (person_id);
CREATE INDEX IF NOT EXISTS idx_documents_type ON documents (type_id);
CREATE INDEX IF NOT EXISTS idx_documents_status ON documents (status);
CREATE INDEX IF NOT EXISTS idx_documents_date_fin ON documents (date_fin)
    WHERE date_fin IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_ft_shares_document ON ft_shares (document_id);

-- === Seed v1 : Contrat, Avenant, Justificatif, Diplôme (applies_to selon
-- pertinence ; sort_order 1-4). Idempotent (ON CONFLICT sur code UNIQUE).
INSERT INTO document_types (id, code, libelle, applies_to, sort_order)
VALUES
    ('bfdc7f1f-bf36-4cbf-be5b-5b2bdafd8bdb', 'contrat',      'Contrat',      'both',    1),
    ('ed7fe83d-0bc0-46da-9141-58f978dd0c1e', 'avenant',      'Avenant',      'both',    2),
    ('86b2eb77-ae0e-49c8-a7c0-072f9dfce58c', 'justificatif', 'Justificatif', 'both',    3),
    ('f10f8d85-f5d7-4ff8-bb65-057ccd9e04cf', 'diplome',      'Diplôme',      'salarie', 4)
ON CONFLICT (code) DO NOTHING;
