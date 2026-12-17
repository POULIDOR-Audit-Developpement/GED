import { useMemo, useRef, useState } from 'react'
import { Eye, FileUp, HelpCircle, Unlink, UserRound, X } from 'lucide-react'
import { extensionFamily, extensionLabel, formatBytes, plusOneYearISO, todayISO } from '../lib/format.js'
import { useDocumentUpload } from '../hooks/useDocumentUpload.js'
import PersonSearchField from './PersonSearchField.jsx'

// Dépôt de documents (Task 11, spec §6) — POST /api/documents multipart via
// useDocumentUpload (fetch direct : useApiMutation du socle impose JSON, cf.
// le hook pour la décision documentée). Drag & drop NATIF (dragover/drop,
// aucune lib), sélection type filtrée par le kind de l'identité choisie
// (tous les types sinon), dates optionnelles, notes, progression en état CSS
// (aucune animation décorative).
//
// Rattachement identité (Task 9, plan 2026-11-22-ged-identities-ged-am) :
// recherche d'identités locales (lookup, seuil persons_lookup) via
// PersonSearchField → carte « identité choisie »
// (nom + badge kind + bouton détacher → document général). Les champs
// FormData texte `ext_kind` + `ext_id` ne sont envoyés QUE si une identité
// est sélectionnée (ensemble ou absents, 422 sinon) ; la résolution du
// snapshot (ext_nom/ext_prenom) est SERVEUR (lecture table `persons`
// locale, fail-closed 422) — le front ne transmet jamais le nom.
//
// Limites client-side = miroir des défauts backend (GED_MAX_FILES_PER_UPLOAD
// 10, GED_MAX_FILE_SIZE_BYTES 50 Mo) — le serveur reste l'arbitre et ses 422
// (« Fichier trop volumineux : … », « Type incohérent : … », « Trop de
// fichiers : … ») sont affichées telles quelles.
//
// v2 (Task 10) : prop `parentDocument` — mode « version/avenant » (ruling 6) :
// titre dédié, type du parent pré-sélectionné, part `parent_document_id`
// envoyée à l'upload, identité du parent pré-remplie (le backend n'hérite
// PAS l'identité du parent : sans pré-remplissage l'avenant d'un document
// rattaché deviendrait un document général). La saisie metadata reste dans
// le dialogue d'édition (ruling 5) ; le hook transporte `metadata` si un
// jour nécessaire.
//
// v3 (Task 4, plan 2026-11-29-ged-generalisation) : le type n'est plus
// obligatoire — type GLOBAL optionnel (« Aucun type », appliqué à tous les
// fichiers) surchargé par fichier via un select « Type global » dans la
// liste. Envoi via le champ multipart `type_ids` — chaîne JSON alignée sur
// l'ordre des `files` (null = sans type), sérialisée par le hook (les
// valeurs objets passent en JSON.stringify) ; l'ancien champ unique
// `type_id` disparaît de l'envoi. Les overrides devenues invalides après
// un changement d'identité retombent sur « Type global » (sinon un type
// hors options partirait au dépôt → 422 « Type incohérent »).
//
// v4 (Task 3, plan 2026-12-02-fiche-personne) : props `identity` (fiche
// personne : {kind, extId, nom, prenom}) — « Déposer pour cette personne »
// pré-remplit l'identité par le MÊME mécanisme que le mode version (prop →
// état initial détachable). La prop est prioritaire APRÈS parentDocument
// (les deux ne surviennent jamais ensemble) ; `onOpenFiche` est forwardée
// à PersonSearchField (chip « Fiche », spec §5.4 — absente = chip non
// rendue, rétro-compatible). L'état interne s'appelle selectedIdentity
// (le nom `identity` est pris par la prop).
const MAX_FILES = 1000
const MAX_SIZE_BYTES = 50 * 1024 * 1024
// Découpage des gros dépôts (design 2026-11-29-ged-upload-bulk) : sous-lots
// séquentiels ≤ 100 fichiers ET ≤ 500 Mo par requête (nginx 1G inchangé).
const MAX_BATCH_FILES = 100
const MAX_BATCH_BYTES = 500 * 1024 * 1024
const sizeLabel = `${Math.round(MAX_SIZE_BYTES / (1024 * 1024))} Mo`

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }

export default function DocumentUpload({
  parentDocument = null,
  identity = null,
  types = [],
  onClose,
  onUploaded,
  onViewDocument,
  onOpenFiche,
}) {
  const [files, setFiles] = useState([])
  const [dragActive, setDragActive] = useState(false)
  const [localError, setLocalError] = useState(null)
  const inputRef = useRef(null)

  // Identité choisie (lookup via PersonSearchField, préremplissage
  // parentDocument/version ou prop identity de la fiche) :
  // { kind, extId, nom, prenom } | null — document général si null.
  // Avenant : identité du parent pré-remplie (v1 item : clés camelCase
  // extKind/extId/extNom/extPrenom). Fiche : prop {kind, extId, nom,
  // prenom} (Task 3) — même mécanisme de pré-remplissage, détachable.
  const [selectedIdentity, setSelectedIdentity] = useState(() => {
    if (parentDocument?.extKind && parentDocument?.extId) {
      return {
        kind: parentDocument.extKind,
        extId: parentDocument.extId,
        nom: parentDocument.extNom ?? '',
        prenom: parentDocument.extPrenom ?? '',
      }
    }
    if (identity?.kind && identity?.extId) {
      return {
        kind: identity.kind,
        extId: identity.extId,
        nom: identity.nom ?? '',
        prenom: identity.prenom ?? '',
      }
    }
    return null
  })

  const { upload, uploading, progress } = useDocumentUpload({
    invalidateKeys: [['documents']],
  })

  const allowedTypes = useMemo(
    () =>
      types.filter(
        (type) =>
          type.actif &&
          (!selectedIdentity ||
            type.applies_to === 'both' ||
            type.applies_to === selectedIdentity.kind),
      ),
    [types, selectedIdentity],
  )

  // Avenant/version (v2 Task 10, ruling 6) : parent prérempli → type du
  // document d'origine pré-sélectionné (s'il est encore proposé) et part
  // `parent_document_id` envoyée telle quelle (422 serveur si parent
  // supprimé — le serveur reste l'arbitre).
  const [typeId, setTypeId] = useState(() =>
    parentDocument?.type_id && allowedTypes.some((type) => type.id === parentDocument.type_id)
      ? parentDocument.type_id
      : '',
  )
  // Overrides de type PAR FICHIER (v3 Task 4) : clé `${name}:${size}` (même
  // clé que la liste ci-dessous) → id de type ; '' ou absence = « Type
  // global » (la valeur du select global s'applique).
  const [fileTypes, setFileTypes] = useState({})
  // Détection IA au dépôt (design 2026-12-17-ged-ia-depot-phase1) :
  // cochée par défaut — décochée = dépôt « sans détection » (aucune
  // écriture automatique IA : classification/métadonnées/identité sautées,
  // OCR et recherche inchangés). Champ multipart `ai_detect`, lot entier.
  const [aiDetect, setAiDetect] = useState(true)
  // Titre optionnel (Task 7, design 2026-11-29-ged-corrections-ia-liste) :
  // affiché et envoyé UNIQUEMENT pour un dépôt mono-fichier (le backend
  // accepte déjà `titre`, défaut = nom du fichier ; imposer le même titre
  // à un lot n'a pas de sens).
  const [titre, setTitre] = useState('')
  const [dateDebut, setDateDebut] = useState('')
  const [dateFin, setDateFin] = useState('')
  const [notes, setNotes] = useState('')

  const addFiles = (fileList) => {
    setLocalError(null)
    const incoming = Array.from(fileList || []).filter((file) => file.size > 0)
    if (incoming.length === 0) return
    setFiles((previous) => {
      const known = new Set(previous.map((file) => `${file.name}:${file.size}`))
      const merged = [...previous]
      for (const file of incoming) {
        const key = `${file.name}:${file.size}`
        if (known.has(key)) continue
        if (merged.length >= MAX_FILES) {
          setLocalError(new Error(`Trop de fichiers : maximum ${MAX_FILES} par dépôt.`))
          break
        }
        if (file.size > MAX_SIZE_BYTES) {
          setLocalError(
            new Error(`Fichier trop volumineux : ${file.name} (maximum ${sizeLabel}).`),
          )
          continue
        }
        known.add(key)
        merged.push(file)
      }
      return merged
    })
  }

  const removeFile = (target) => {
    const key = `${target.name}:${target.size}`
    setFiles((previous) => previous.filter((file) => file !== target))
    // L'override de type part avec le fichier (nouvel objet filtré, jamais
    // de mutation de l'état existant).
    setFileTypes((previous) => {
      if (!(key in previous)) return previous
      return Object.fromEntries(
        Object.entries(previous).filter(([fileKey]) => fileKey !== key),
      )
    })
  }

  // En-tête de la file d'attente (design 2026-12-02-modale-depot-ergonomie) :
  // volume total du lot en attente + « Tout vider ». La file ET les overrides
  // de type partent ensemble (nouveaux objets, jamais de mutation) — rien
  // n'est encore déposé, pas de confirmation.
  const totalBytes = useMemo(() => files.reduce((sum, file) => sum + file.size, 0), [files])
  const clearFiles = () => {
    setFiles([])
    setFileTypes({})
  }
  // Libellé du type global actif (tags « Lot : … » et option « Défaut (…) »
  // des cartes fichier).
  const globalTypeLabel = allowedTypes.find((type) => type.id === typeId)?.libelle

  // Changement d'identité (choix via PersonSearchField ou détachement) : le
  // type courant ne reste sélectionné que s'il reste valide pour le NOUVEAU
  // kind (« both » toujours, kind ciblé si identique) — sinon le select
  // retombe sur « Choisir un type… » (sinon un type hors options resterait
  // dans l'état et partirait au dépôt → 422 « Type incohérent »).
  // MIROIR v3 : les overrides par fichier suivent la même règle — toute
  // entrée devenue invalide retombe sur « Type global » ('').
  const changeIdentity = (next) => {
    setSelectedIdentity(next)
    const stillAllowed = (id) => {
      const type = types.find((item) => item.id === id)
      return Boolean(type && (type.applies_to === 'both' || type.applies_to === next?.kind))
    }
    setTypeId((current) => (current && stillAllowed(current) ? current : ''))
    setFileTypes((current) => {
      let changed = false
      const nextMap = {}
      for (const [key, value] of Object.entries(current)) {
        const keep = !value || stillAllowed(value)
        if (!keep) changed = true
        nextMap[key] = keep ? value : ''
      }
      return changed ? nextMap : current
    })
  }

  // Dépôt en masse : découpage en sous-lots + accumulation des résultats.
  const [batchLabel, setBatchLabel] = useState('')
  const [createdCount, setCreatedCount] = useState(0)
  const [skippedAll, setSkippedAll] = useState([])

  const buildBatches = (list) => {
    const batches = []
    let current = []
    let bytes = 0
    for (const file of list) {
      // Bornes : nb fichiers OU volume cumulé (un fichier isolé > 500 Mo
      // part seul — le cap 50 Mo/fichier backend le refusera à part, 422).
      if (current.length > 0 && (current.length >= MAX_BATCH_FILES || bytes + file.size > MAX_BATCH_BYTES)) {
        batches.push(current)
        current = []
        bytes = 0
      }
      current.push(file)
      bytes += file.size
    }
    if (current.length > 0) batches.push(current)
    return batches
  }

  const submit = async (event) => {
    event.preventDefault()
    setLocalError(null)
    setSkippedAll([])
    setCreatedCount(0)
    if (files.length === 0) {
      setLocalError(new Error('Ajoutez au moins un fichier.'))
      return
    }
    const batches = buildBatches(files)
    const createdAll = []
    const skippedLocal = []
    try {
      // Séquentiel STRICT (anti-saturation) : un seul sous-lot en vol à la
      // fois — le traitement aval reste dans la file du worker.
      for (let index = 0; index < batches.length; index++) {
        setBatchLabel(`Lot ${index + 1}/${batches.length}`)
        const batch = batches[index]
        const body = await upload({
          files: batch,
          fields: {
            // v3 Task 4 : `type_ids` (chaîne JSON côté hook) — par fichier :
            // override dédiée, sinon type global, sinon null = sans type.
            // Aligné sur l'ordre des fichiers DU SOUS-LOT (contrat backend).
            type_ids: batch.map((file) => fileTypes[`${file.name}:${file.size}`] || typeId || null),
            // Titre mono-fichier (Task 7) : envoyé seulement si renseigné —
            // sinon le serveur prend le nom du fichier (défaut v1).
            ...(batch.length === 1 && titre.trim() ? { titre: titre.trim() } : {}),
            // Identité : ENSEMBLE ou absents (422 serveur sinon) — le snapshot
            // ext_nom/ext_prenom est résolu côté serveur, jamais transmis.
            ...(selectedIdentity ? { ext_kind: selectedIdentity.kind, ext_id: selectedIdentity.extId } : {}),
            date_debut: dateDebut,
            date_fin: dateFin,
            notes: notes.trim(),
            parent_document_id: parentDocument?.id,
            // Détection IA du lot (design 2026-12-17) : « true »/« false »
            // en chaîne — le multipart ne transporte que du texte.
            ai_detect: aiDetect ? 'true' : 'false',
          },
        })
        const items = Array.isArray(body?.items) ? body.items : []
        createdAll.push(...items)
        if (Array.isArray(body?.skipped)) skippedLocal.push(...body.skipped)
        setCreatedCount(createdAll.length)
        setSkippedAll(skippedLocal)
      }
      setBatchLabel('')
      if (createdAll.length > 0) onUploaded?.(createdAll)
      // Des doublons ignorés → le dialogue RESTE ouvert (avertissement +
      // « Visualiser »). Sinon : fermeture (comportement historique).
      if (skippedLocal.length === 0) onClose()
    } catch (error) {
      setBatchLabel('')
      setLocalError(error)
    }
  }

  return (
    <div className="hub-modal-backdrop" onClick={uploading ? undefined : onClose}>
      <div
        className="hub-modal ged-upload-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Déposer des documents"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-3)', minWidth: 0 }}>
            <span className="ged-upload-header-icon">
              <FileUp size={18} strokeWidth={1.8} aria-hidden="true" />
            </span>
            <div style={{ minWidth: 0 }}>
              <h2 className="hub-modal-title">
                {parentDocument
                  ? `Ajouter une version — ${parentDocument.titre}`
                  : 'Déposer des documents'}
              </h2>
              <p className="ged-upload-subtitle" style={{ margin: 0 }}>
                Importation unitaire ou par lot (jusqu'à {MAX_FILES} fichiers • {sizeLabel} max/fichier)
              </p>
            </div>
          </div>
          <button
            type="button"
            className="hub-icon-button"
            aria-label="Fermer"
            title="Fermer"
            onClick={onClose}
            disabled={uploading}
            style={{ width: 32, height: 32, flexShrink: 0 }}
          >
            <X size={16} />
          </button>
        </div>
        <div className="hub-modal-body">
          {parentDocument && (
            <p style={{ margin: '0 0 var(--hub-space-3)', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              Nouvelle version de « {parentDocument.titre} » ({parentDocument.filename}) —
              elle sera chaînée après ce document (chaîne visible via l'icône Versions).
            </p>
          )}
          {localError && (
            <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
              {localError.message}
            </div>
          )}

          <div className="ged-upload-grid">
            <section className="ged-upload-col-files" aria-label="Sélection des fichiers">
          <div
            className={`ged-dropzone${dragActive ? ' ged-dropzone--active' : ''}`}
            role="button"
            tabIndex={0}
            aria-label="Glissez-déposez vos fichiers ici ou cliquez pour parcourir"
            onClick={() => inputRef.current?.click()}
            onKeyDown={(event) => {
              if (event.key === 'Enter' || event.key === ' ') {
                event.preventDefault()
                inputRef.current?.click()
              }
            }}
            onDragOver={(event) => {
              event.preventDefault()
              setDragActive(true)
            }}
            onDragLeave={() => setDragActive(false)}
            onDrop={(event) => {
              event.preventDefault()
              setDragActive(false)
              addFiles(event.dataTransfer.files)
            }}
          >
            <span
              aria-hidden="true"
              style={{
                width: 34,
                height: 34,
                borderRadius: 'var(--radius-hub-full)',
                background: 'var(--hub-color-surface-muted)',
                color: 'var(--hub-color-primary)',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <FileUp size={17} strokeWidth={1.6} />
            </span>
            <p style={{ margin: 0, fontWeight: 'var(--hub-font-weight-medium)' }}>
              Glissez vos fichiers ici ou{' '}
              <span style={{ color: 'var(--hub-color-primary)', textDecoration: 'underline', textUnderlineOffset: 2 }}>
                parcourir
              </span>
            </p>
            <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              PDF, Word, Excel, Images — {sizeLabel} max par fichier
            </p>
            <input
              ref={inputRef}
              type="file"
              multiple
              style={{ display: 'none' }}
              onChange={(event) => {
                addFiles(event.target.files)
                event.target.value = ''
              }}
            />
          </div>

          <div className="ged-upload-queue-head">
            <div className="ged-upload-queue-stats">
              <span>File d'attente</span>
              <span className="ged-upload-queue-pill">
                {files.length} fichier{files.length > 1 ? 's' : ''}
              </span>
              {files.length > 0 && (
                <span style={{ fontWeight: 'var(--hub-font-weight-normal)' }}>{formatBytes(totalBytes)}</span>
              )}
            </div>
            <button
              type="button"
              className="ged-upload-queue-clear"
              onClick={clearFiles}
              disabled={uploading || files.length === 0}
            >
              Tout vider
            </button>
          </div>
          {files.length === 0 ? (
            <div className="ged-upload-empty">
              <strong style={{ fontWeight: 'var(--hub-font-weight-medium)', color: 'var(--hub-color-text)' }}>
                Aucun document dans la file
              </strong>
              <span>Déposez des fichiers ci-dessus pour préparer le dépôt.</span>
            </div>
          ) : (
            <div className="ged-upload-queue-list">
              {files.map((file) => {
                const fileKey = `${file.name}:${file.size}`
                // MIROIR de l'envoi (`type_ids`) : override par fichier,
                // sinon type global, sinon null = fichier non typé.
                const effectiveType = fileTypes[fileKey] || typeId || null
                const isOverride = Boolean(fileTypes[fileKey])
                const extLabel = extensionLabel(file.name)
                const extFamily = extensionFamily(file.name)
                return (
                  <div
                    key={fileKey}
                    className={`ged-upload-file-card${isOverride ? ' ged-upload-file-card--override' : ''}`}
                  >
                    <span
                      className={`ged-upload-file-ext ${
                        extLabel && extFamily !== 'autre'
                          ? `ged-upload-file-ext--${extFamily}`
                          : 'ged-upload-file-ext--autre'
                      }`}
                    >
                      {extLabel || '·'}
                    </span>
                    <span className="ged-upload-file-info">
                      <span className="ged-upload-file-name" title={file.name}>
                        {file.name}
                      </span>
                      <span className="ged-upload-file-meta">
                        <span>{formatBytes(file.size)}</span>
                        <span>•</span>
                        {isOverride ? (
                          <span className="ged-upload-file-tag ged-upload-file-tag--custom">Type spécifique</span>
                        ) : effectiveType ? (
                          <span className="ged-upload-file-tag">Lot : {globalTypeLabel}</span>
                        ) : (
                          <span className="ged-upload-file-tag">Non typé</span>
                        )}
                      </span>
                    </span>
                    <select
                      className="hub-select ged-upload-file-select"
                      aria-label={`Type de ${file.name}`}
                      value={fileTypes[fileKey] ?? ''}
                      onChange={(e) =>
                        setFileTypes((prev) => ({
                          ...prev,
                          [fileKey]: e.target.value,
                        }))
                      }
                      disabled={uploading}
                    >
                      <option value="">{globalTypeLabel ? `Défaut (${globalTypeLabel})` : 'Aucun type'}</option>
                      {allowedTypes.map((type) => (
                        <option key={type.id} value={type.id}>
                          {type.libelle}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="ged-upload-file-remove"
                      aria-label={`Retirer ${file.name}`}
                      onClick={() => removeFile(file)}
                      disabled={uploading}
                    >
                      <X size={14} />
                    </button>
                  </div>
                )
              })}
            </div>
          )}
          </section>

            <section className="ged-upload-col-meta" aria-label="Indexation et métadonnées">
              <div className="hub-field">
                <div className="ged-upload-label-row">
                  <span
                    className="hub-label"
                    style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}
                  >
                    Identité liée
                    <span className="ged-upload-tip" tabIndex={0} role="note" aria-label="Aide : identité liée">
                      <HelpCircle size={13} className="hub-icon" aria-hidden="true" />
                      <span className="ged-upload-tip-content" role="tooltip">
                        Laissez vide = Document général (accessible à tous). Tapez au moins
                        2 caractères pour chercher une identité (nom, prénom, référence dossier).
                      </span>
                    </span>
                  </span>
                  {selectedIdentity ? (
                    <span className="hub-badge hub-badge-success">
                      {KIND_LABELS[selectedIdentity.kind] ?? selectedIdentity.kind}
                    </span>
                  ) : (
                    <span className="hub-badge ged-badge-muted">Document général</span>
                  )}
                </div>
                {selectedIdentity ? (
                  <div
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 'var(--hub-space-2)',
                      padding: 'var(--hub-space-2) var(--hub-space-3)',
                      border: '1px solid var(--hub-color-border)',
                      borderRadius: 'var(--radius-hub)',
                      flexWrap: 'wrap',
                    }}
                  >
                    <span
                      style={{
                        display: 'inline-flex',
                        alignItems: 'center',
                        gap: 'var(--hub-space-2)',
                        minWidth: 0,
                        flexWrap: 'wrap',
                      }}
                    >
                      <UserRound size={16} strokeWidth={1.5} className="hub-icon" aria-hidden="true" />
                      <span style={{ fontWeight: 'var(--hub-font-weight-medium)' }}>
                        {[selectedIdentity.nom, selectedIdentity.prenom].filter(Boolean).join(' ')}
                      </span>
                      <span className="hub-badge hub-badge--pill">
                        {KIND_LABELS[selectedIdentity.kind] ?? selectedIdentity.kind}
                      </span>
                    </span>
                    <button
                      type="button"
                      className="hub-button hub-button-secondary hub-button--sm"
                      onClick={() => changeIdentity(null)}
                      title="Détacher l'identité — le dépôt deviendra un document général"
                    >
                      <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                        <Unlink size={14} className="hub-icon" /> Détacher
                      </span>
                    </button>
                  </div>
                ) : (
                  <PersonSearchField onSelected={changeIdentity} onOpenFiche={onOpenFiche} />
                )}
              </div>

              <label className="hub-field">
                <span className="ged-upload-label-row">
                  <span className="hub-label">Type de document (par défaut)</span>
                  <span className="ged-upload-helper">Appliqué aux fichiers non typés</span>
                </span>
                <select
                  className="hub-select"
                  value={typeId}
                  onChange={(event) => setTypeId(event.target.value)}
                >
                  <option value="">Aucun type</option>
                  {allowedTypes.map((type) => (
                    <option key={type.id} value={type.id}>
                      {type.libelle}
                      {!selectedIdentity &&
                        (type.applies_to !== 'both'
                          ? ` (identité ${type.applies_to === 'client' ? 'cliente' : 'salarié'} requise)`
                          : '')}
                    </option>
                  ))}
                </select>
              </label>

              <label className="hub-field">
                <span className="ged-upload-label-row">
                  <span className="hub-switch">
                    <input
                      type="checkbox"
                      checked={aiDetect}
                      onChange={(event) => setAiDetect(event.target.checked)}
                    />
                  </span>
                  <span className="hub-label">Détection IA</span>
                </span>
                <span className="ged-upload-helper">
                  Type et métadonnées proposés automatiquement après le dépôt —
                  décoché pour un dépôt sans détection (relance possible plus tard)
                </span>
              </label>

              {files.length === 1 && (
                <label className="hub-field">
                  <span className="ged-upload-label-row">
                    <span className="hub-label">Titre (optionnel)</span>
                    <span className="ged-upload-helper">Mono-fichier</span>
                  </span>
                  <input
                    className="hub-input"
                    value={titre}
                    placeholder="Sinon : nom du fichier"
                    onChange={(event) => setTitre(event.target.value)}
                    disabled={uploading}
                  />
                </label>
              )}

              <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 'var(--hub-space-3)' }}>
                {/* Raccourcis de dates : chips DANS la ligne de label (design
                    2026-12-03), bouton HORS du <label> (a11y — htmlFor + id),
                    +1 an basé sur la date de début si renseignée, sinon
                    aujourd'hui. Inputs natifs `type=date` (choix utilisateur). */}
                <div className="hub-field">
                  <div className="ged-upload-label-row">
                    <label className="hub-label" htmlFor="depot-date-debut">
                      Date de début
                    </label>
                    <button
                      type="button"
                      className="ged-upload-date-chip"
                      onClick={() => setDateDebut(todayISO())}
                      disabled={uploading}
                      title="Insérer la date du jour"
                    >
                      Aujourd'hui
                    </button>
                  </div>
                  <input
                    id="depot-date-debut"
                    type="date"
                    className="hub-input"
                    value={dateDebut}
                    onChange={(event) => setDateDebut(event.target.value)}
                  />
                </div>
                <div className="hub-field">
                  <div className="ged-upload-label-row">
                    <label className="hub-label" htmlFor="depot-date-fin">
                      Échéance
                    </label>
                    <button
                      type="button"
                      className="ged-upload-date-chip"
                      onClick={() => setDateFin(plusOneYearISO(dateDebut || null))}
                      disabled={uploading}
                      title={dateDebut ? 'À partir de la date de début' : "À partir d'aujourd'hui"}
                    >
                      +1 an
                    </button>
                  </div>
                  <input
                    id="depot-date-fin"
                    type="date"
                    className="hub-input"
                    value={dateFin}
                    onChange={(event) => setDateFin(event.target.value)}
                  />
                </div>
              </div>

              <label className="hub-field">
                <span className="hub-label">Notes / Observations</span>
                <textarea
                  className="hub-input"
                  rows={2}
                  value={notes}
                  placeholder="Commentaire interne, référence dossier…"
                  onChange={(event) => setNotes(event.target.value)}
                />
              </label>
            </section>
          </div>

          {uploading && (
            <div>
              <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 'var(--hub-font-size-sm)', color: 'var(--hub-color-muted)' }}>
                <span>Envoi en cours…</span>
                <span>{batchLabel ? `${batchLabel} — ` : ''}{progress} %</span>
              </div>
              <div className="ged-progress" role="progressbar" aria-valuenow={progress} aria-valuemin={0} aria-valuemax={100}>
                <div style={{ width: `${progress}%` }} />
              </div>
            </div>
          )}
        </div>
        <div className="hub-modal-footer">
          {skippedAll.length > 0 && (
            <div className="hub-alert hub-alert-warning" role="status">
              <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-2)', width: '100%' }}>
                <strong>
                  {createdCount} document{createdCount > 1 ? 's' : ''} déposé{createdCount > 1 ? 's' : ''},{' '}
                  {skippedAll.length} fichier{skippedAll.length > 1 ? 's' : ''} ignoré{skippedAll.length > 1 ? 's' : ''} comme doublon{skippedAll.length > 1 ? 's' : ''} (même contenu) :
                </strong>
                <ul style={{ margin: 0, paddingLeft: 'var(--hub-space-4)', display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-1)' }}>
                  {skippedAll.map((entry, index) => (
                    <li key={`${entry.filename}:${index}`} style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-2)', flexWrap: 'wrap' }}>
                      <span>{entry.filename}</span>
                      {entry.reason === 'duplicate_existing' && entry.existing_titre && (
                        <span style={{ color: 'var(--hub-color-muted)' }}>
                          — déjà dans la GED : « {entry.existing_titre} »
                        </span>
                      )}
                      {entry.reason === 'duplicate_in_batch' && (
                        <span style={{ color: 'var(--hub-color-muted)' }}>— doublon d'un fichier de ce dépôt</span>
                      )}
                      {entry.reason === 'duplicate_existing' && entry.existing_document_id && onViewDocument && (
                        <button
                          type="button"
                          className="hub-button hub-button-secondary"
                          style={{ minHeight: 28, padding: '0 8px', fontSize: 'var(--hub-font-size-xs)' }}
                          onClick={() => onViewDocument(entry.existing_document_id)}
                        >
                          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-1)' }}>
                            <Eye size={14} className="hub-icon" />
                            Visualiser le doublon
                          </span>
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          )}
          <div className="ged-upload-footer-summary">
            {files.length === 0 ? (
              <span>Sélectionnez au moins un document à déposer</span>
            ) : (
              <>
                <span>
                  Prêt :{' '}
                  <strong style={{ color: 'var(--hub-color-text)' }}>
                    {files.length} document{files.length > 1 ? 's' : ''}
                  </strong>
                </span>
                {selectedIdentity ? (
                  <span className="hub-badge hub-badge-success">
                    Lié à {[selectedIdentity.nom, selectedIdentity.prenom].filter(Boolean).join(' ')}
                  </span>
                ) : (
                  <span className="hub-badge ged-badge-muted">Dépôt général</span>
                )}
              </>
            )}
          </div>
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={uploading}>
            Annuler
          </button>
          <button
            type="button"
            className="hub-button"
            onClick={submit}
            disabled={uploading || files.length === 0}
          >
            {uploading ? `Envoi… ${progress} %` : files.length > 1 ? `Déposer (${files.length})` : 'Déposer le document'}
          </button>
        </div>
      </div>
    </div>
  )
}
