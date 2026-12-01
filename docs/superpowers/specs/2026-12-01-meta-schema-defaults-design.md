# Design — Métadonnées par défaut par type de document

Date : 2026-12-01 · Branche : `feat/meta-schema-defaults` · Taille : petite

## Intention

Faciliter la prise en main de la GED : chaque type de document doit présenter
une base de 5-6 métadonnées dès l'installation / la mise à jour, que l'admin
ajuste ensuite librement. Le CRUD admin existe déjà
(Administration → Types de documents → formulaire du type, champ `meta_schema`)
— la fonctionnalité se limite donc à l'**amorçage** des bases par défaut et à un
**bouton de réinitialisation**.

## Objectifs

- Les 14 types seedés (`contrat`, `avenant`, `justificatif`, `diplome`,
  `facture`, `devis`, `attestation`, `bulletin_salaire`, `certificat`,
  `piece_identite`, `rib`, `courrier`, `assurance`, `autre`) reçoivent leur base
  de métadonnées (genres `text` / `number` / `date` uniquement).
- L'admin peut remettre un type à sa base par défaut en un clic.

## Non-objectifs

- Pas de nouveau genre « liste de choix » (validé en session : reporté à plus tard).
- Pas de table dédiée de définitions : on reste sur `document_types.meta_schema` JSONB.
- Pas de base pour les types personnalisés créés par l'admin (aucune définition pour eux).

## Anti-objectifs

- Écraser un `meta_schema` déjà personnalisé par un admin.

## Approches considérées

1. **Migration SQL idempotente (retenue)** — `backend/migrations/016_default_meta_schemas.sql` :
   `UPDATE document_types SET meta_schema = '[…]'::jsonb WHERE code = '<code>' AND meta_schema IS NULL`.
   Suit le pattern maison des seeds de types (migrations 001 / 002 / 006), appliquée
   au boot par `hub_client::database::apply_migrations`, garantie idempotente.
2. **Table dédiée `metadata_definitions`** — rejetée : duplique `meta_schema`,
   imposerait une refonte backend + frontend sans bénéfice utilisateur.
3. **Seed runtime au boot côté Rust** — rejeté : le parc impose des migrations SQL
   idempotentes ; plus de code pour le même résultat.

## Décisions (validées en session, 01/12/2026)

- **Contenu de la base** : le tableau ci-dessous (validé tel quel, sans correction).
- **Garde-fou** : ne préremplir que les schémas vides (`meta_schema IS NULL`)
  — jamais d'écrasement d'une config existante.
- **Restauration** : bouton « Réinitialiser les métadonnées par défaut » dans le
  formulaire du type (`TypeForm`, AdminView) + endpoint admin
  `POST /api/document-types/{id}/reset-meta`.
- **Source de vérité runtime** : constante Rust `DEFAULT_META_SCHEMAS` dans le
  backend (module dédié, ex. `backend/src/meta_defaults.rs`) ; la migration 016
  embarque les mêmes JSON. Un test unitaire compare la constante au contenu de la
  migration pour prévenir toute dérive entre les deux.
- Types dont le code n'a pas de base définie (types personnalisés) : le bouton est
  caché côté front (exposition `has_default_meta` dans `type_json`) ou l'endpoint
  répond 404 avec message clair — au choix du builder, sans changer le périmètre.

## La base (source de vérité)

Format : `clé` « Libellé » (genre).

| Type (code) | Métadonnées par défaut |
|---|---|
| Contrat de travail (`contrat`) | `type_contrat` « Type de contrat » (texte) · `date_embauche` « Date d'embauche » (date) · `poste` « Poste » (texte) · `service` « Service » (texte) · `duree_mois` « Durée en mois » (nombre) · `coefficient` « Coefficient » (nombre) |
| Avenant (`avenant`) | `numero_avenant` « N° d'avenant » (nombre) · `date_effet` « Date d'effet » (date) · `motif` « Motif » (texte) · `nature_modification` « Nature de la modification » (texte) · `nouveau_poste` « Nouveau poste » (texte) |
| Justificatif (`justificatif`) | `type_justificatif` « Type de justificatif » (texte) · `organisme_emetteur` « Organisme émetteur » (texte) · `date_emission` « Date d'émission » (date) · `periode_concernee` « Période concernée » (texte) · `reference` « Référence » (texte) |
| Diplôme (`diplome`) | `intitule` « Intitulé » (texte) · `niveau` « Niveau » (texte) · `organisme` « Organisme » (texte) · `annee_obtention` « Année d'obtention » (nombre) · `mention` « Mention » (texte) |
| Facture (`facture`) | `numero_facture` « N° de facture » (texte) · `fournisseur` « Fournisseur » (texte) · `date_facture` « Date » (date) · `montant_ht` « Montant HT » (nombre) · `montant_ttc` « Montant TTC » (nombre) · `date_echeance` « Date d'échéance » (date) |
| Devis (`devis`) | `numero_devis` « N° de devis » (texte) · `fournisseur` « Fournisseur » (texte) · `date_devis` « Date » (date) · `montant_ht` « Montant HT » (nombre) · `date_acceptation` « Date d'acceptation » (date) |
| Attestation (`attestation`) | `type_attestation` « Type d'attestation » (texte) · `organisme_emetteur` « Organisme émetteur » (texte) · `date_emission` « Date d'émission » (date) · `periode_concernee` « Période concernée » (texte) |
| Bulletin de salaire (`bulletin_salaire`) | `periode` « Période » (texte) · `mois` « Mois » (nombre) · `annee` « Année » (nombre) · `salaire_brut` « Salaire brut » (nombre) · `net_a_payer` « Net à payer » (nombre) |
| Certificat (`certificat`) | `type_certificat` « Type de certificat » (texte) · `emetteur` « Émetteur » (texte) · `date_emission` « Date d'émission » (date) · `date_expiration` « Date d'expiration » (date) |
| Pièce d'identité (`piece_identite`) | `type_piece` « Type de pièce » (texte) · `numero_piece` « N° de la pièce » (texte) · `date_delivrance` « Date de délivrance » (date) · `date_expiration` « Date d'expiration » (date) · `autorite` « Autorité » (texte) |
| RIB (`rib`) | `titulaire` « Titulaire » (texte) · `banque` « Banque » (texte) · `iban` « IBAN » (texte) · `bic` « BIC » (texte) |
| Courrier (`courrier`) | `nature` « Nature » (texte) · `interlocuteur` « Interlocuteur » (texte) · `date_courrier` « Date » (date) · `reference` « Référence » (texte) · `reponse_avant_le` « Réponse attendue avant le » (date) |
| Assurance (`assurance`) | `assureur` « Assureur » (texte) · `numero_police` « N° de police » (texte) · `type_garantie` « Type de garantie » (texte) · `date_debut` « Date de début » (date) · `date_echeance` « Date d'échéance » (date) |
| Autre (`autre`) | `description` « Description » (texte) · `categorie` « Catégorie » (texte) · `date_document` « Date du document » (date) · `auteur` « Auteur » (texte) |

## Laissé au builder

- Clés techniques ci-dessus ; libellés exacts = tableau (source de vérité).
- Validation inchangée (`validate_meta_schema`) — aucun nouveau kind.
- Frontend : bouton dans `TypeForm` (style secondaire/danger, confirmation avant
  appel), refresh du type après succès ; suivre les conventions existantes
  (pas d'emoji, feedback via les mécanismes en place).
- Vérification : cycle `verify-feature` — migration appliquée au boot, schémas
  préremplis sur base vierge, config personnalisée préservée, bouton reset fonctionnel.
- À la fusion : gate `release-on-main` (bump de version + CHANGELOG).
