// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

//! Métadonnées par défaut par type de document (design
//! 2026-12-01-meta-schema-defaults) — base de 4-6 champs seedée par la
//! migration 016 et réappliquable par l'endpoint admin reset-meta (Task 2).
//!
//! La constante ci-dessous est la source de vérité RUNTIME ; la migration
//! `016_default_meta_schemas.sql` embarque les mêmes JSON. Le test
//! [`tests::migration_matches_defaults`] garantit que chaque énoncé de la
//! migration embarque EXACTEMENT le JSON du const (containment byte à byte
//! const → migration) et que la migration ne contient AUCUN autre énoncé
//! (cardinalité) — toute divergence casse la compilation des tests.
//!
//! Schéma de chaque champ : {key ≤ 64, label non vide, kind ∈ text|number|date}
//! — miroir de `validate_meta_schema` (routes/document_types.rs).

/// Base par défaut par code de type — `(code, JSON canonique compact)`.
/// Ordre des clés fixe (`key`/`label`/`kind`) : la migration 016 embarque
/// ces chaînes EXACTES (test anti-dérive `migration_matches_defaults`).
pub const DEFAULT_META_SCHEMAS: &[(&str, &str)] = &[
    (
        "contrat",
        r#"[{"key":"type_contrat","label":"Type de contrat","kind":"text"},{"key":"date_embauche","label":"Date d'embauche","kind":"date"},{"key":"poste","label":"Poste","kind":"text"},{"key":"service","label":"Service","kind":"text"},{"key":"duree_mois","label":"Durée en mois","kind":"number"},{"key":"coefficient","label":"Coefficient","kind":"number"}]"#,
    ),
    (
        "avenant",
        r#"[{"key":"numero_avenant","label":"N° d'avenant","kind":"number"},{"key":"date_effet","label":"Date d'effet","kind":"date"},{"key":"motif","label":"Motif","kind":"text"},{"key":"nature_modification","label":"Nature de la modification","kind":"text"},{"key":"nouveau_poste","label":"Nouveau poste","kind":"text"}]"#,
    ),
    (
        "justificatif",
        r#"[{"key":"type_justificatif","label":"Type de justificatif","kind":"text"},{"key":"organisme_emetteur","label":"Organisme émetteur","kind":"text"},{"key":"date_emission","label":"Date d'émission","kind":"date"},{"key":"periode_concernee","label":"Période concernée","kind":"text"},{"key":"reference","label":"Référence","kind":"text"}]"#,
    ),
    (
        "diplome",
        r#"[{"key":"intitule","label":"Intitulé","kind":"text"},{"key":"niveau","label":"Niveau","kind":"text"},{"key":"organisme","label":"Organisme","kind":"text"},{"key":"annee_obtention","label":"Année d'obtention","kind":"number"},{"key":"mention","label":"Mention","kind":"text"}]"#,
    ),
    (
        "facture",
        r#"[{"key":"numero_facture","label":"N° de facture","kind":"text"},{"key":"fournisseur","label":"Fournisseur","kind":"text"},{"key":"date_facture","label":"Date","kind":"date"},{"key":"montant_ht","label":"Montant HT","kind":"number"},{"key":"montant_ttc","label":"Montant TTC","kind":"number"},{"key":"date_echeance","label":"Date d'échéance","kind":"date"}]"#,
    ),
    (
        "devis",
        r#"[{"key":"numero_devis","label":"N° de devis","kind":"text"},{"key":"fournisseur","label":"Fournisseur","kind":"text"},{"key":"date_devis","label":"Date","kind":"date"},{"key":"montant_ht","label":"Montant HT","kind":"number"},{"key":"date_acceptation","label":"Date d'acceptation","kind":"date"}]"#,
    ),
    (
        "attestation",
        r#"[{"key":"type_attestation","label":"Type d'attestation","kind":"text"},{"key":"organisme_emetteur","label":"Organisme émetteur","kind":"text"},{"key":"date_emission","label":"Date d'émission","kind":"date"},{"key":"periode_concernee","label":"Période concernée","kind":"text"}]"#,
    ),
    (
        "bulletin_salaire",
        r#"[{"key":"periode","label":"Période","kind":"text"},{"key":"mois","label":"Mois","kind":"number"},{"key":"annee","label":"Année","kind":"number"},{"key":"salaire_brut","label":"Salaire brut","kind":"number"},{"key":"net_a_payer","label":"Net à payer","kind":"number"}]"#,
    ),
    (
        "certificat",
        r#"[{"key":"type_certificat","label":"Type de certificat","kind":"text"},{"key":"emetteur","label":"Émetteur","kind":"text"},{"key":"date_emission","label":"Date d'émission","kind":"date"},{"key":"date_expiration","label":"Date d'expiration","kind":"date"}]"#,
    ),
    (
        "piece_identite",
        r#"[{"key":"type_piece","label":"Type de pièce","kind":"text"},{"key":"numero_piece","label":"N° de la pièce","kind":"text"},{"key":"date_delivrance","label":"Date de délivrance","kind":"date"},{"key":"date_expiration","label":"Date d'expiration","kind":"date"},{"key":"autorite","label":"Autorité","kind":"text"}]"#,
    ),
    (
        "rib",
        r#"[{"key":"titulaire","label":"Titulaire","kind":"text"},{"key":"banque","label":"Banque","kind":"text"},{"key":"iban","label":"IBAN","kind":"text"},{"key":"bic","label":"BIC","kind":"text"}]"#,
    ),
    (
        "courrier",
        r#"[{"key":"nature","label":"Nature","kind":"text"},{"key":"interlocuteur","label":"Interlocuteur","kind":"text"},{"key":"date_courrier","label":"Date","kind":"date"},{"key":"reference","label":"Référence","kind":"text"},{"key":"reponse_avant_le","label":"Réponse attendue avant le","kind":"date"}]"#,
    ),
    (
        "assurance",
        r#"[{"key":"assureur","label":"Assureur","kind":"text"},{"key":"numero_police","label":"N° de police","kind":"text"},{"key":"type_garantie","label":"Type de garantie","kind":"text"},{"key":"date_debut","label":"Date de début","kind":"date"},{"key":"date_echeance","label":"Date d'échéance","kind":"date"}]"#,
    ),
    (
        "autre",
        r#"[{"key":"description","label":"Description","kind":"text"},{"key":"categorie","label":"Catégorie","kind":"text"},{"key":"date_document","label":"Date du document","kind":"date"},{"key":"auteur","label":"Auteur","kind":"text"}]"#,
    ),
];

/// Base par défaut d'un code de type — `None` si le code n'a pas de base
/// (types personnalisés créés par l'admin : l'endpoint répond 404).
pub fn default_for_code(code: &str) -> Option<serde_json::Value> {
    DEFAULT_META_SCHEMAS
        .iter()
        .find(|(c, _)| *c == code)
        .and_then(|(_, json)| serde_json::from_str(json).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_schemas() {
        for (code, json) in DEFAULT_META_SCHEMAS {
            let schema: Vec<serde_json::Value> =
                serde_json::from_str(json).unwrap_or_else(|e| panic!("{code}: {e}"));
            assert!(!schema.is_empty(), "{code}: la base ne doit pas être vide");
            let mut seen = std::collections::HashSet::new();
            for field in &schema {
                let key = field
                    .get("key")
                    .and_then(|v| v.as_str())
                    .expect("{code}: key");
                assert!(
                    !key.is_empty() && key.chars().count() <= 64,
                    "{code}: clé {key}"
                );
                assert!(seen.insert(key), "{code}: clé dupliquée {key}");
                assert!(
                    !field
                        .get("label")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .is_empty(),
                    "{code}: label"
                );
                assert!(
                    matches!(
                        field.get("kind").and_then(|v| v.as_str()),
                        Some("text" | "number" | "date")
                    ),
                    "{code}: kind invalide"
                );
            }
        }
    }

    #[test]
    fn migration_matches_defaults() {
        let sql = include_str!("../migrations/016_default_meta_schemas.sql");
        // Cardinalité : autant d'énoncés UPDATE que de codes — détecte un
        // énoncé en trop (code absent du const : seed silencieux, reset 404)
        // ou dupliqué (dernier UPDATE gagnant en SQL, divergence du const).
        assert_eq!(
            sql.matches("UPDATE document_types SET meta_schema").count(),
            DEFAULT_META_SCHEMAS.len(),
            "la migration ne doit contenir EXACTEMENT un énoncé par code du const"
        );
        for (code, json) in DEFAULT_META_SCHEMAS {
            let expected = format!(
                "UPDATE document_types SET meta_schema = $json${json}$json$::jsonb WHERE code = '{code}' AND meta_schema IS NULL;"
            );
            assert!(
                sql.contains(&expected),
                "{code}: énoncé absent ou divergent"
            );
        }
    }

    #[test]
    fn default_for_code_lookup() {
        assert!(default_for_code("contrat").is_some());
        assert!(default_for_code("type-personnalise").is_none());
    }
}
