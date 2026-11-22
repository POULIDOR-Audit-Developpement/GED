import { useMemo, useRef, useState } from 'react'
import { FileUp, X } from 'lucide-react'
import { useDocumentUpload } from '../hooks/useDocumentUpload.js'

// Dépôt de documents (Task 11, spec §6) — POST /api/documents multipart via
// useDocumentUpload (fetch direct : useApiMutation du socle impose JSON, cf.
// le hook pour la décision documentée). Drag & drop NATIF (dragover/drop,
// aucune lib), sélection type filtrée par le kind de la fiche quand le dépôt
// part d'une fiche (tous les types sinon), dates optionnelles, notes,
// progression en état CSS (aucune animation décorative).
//
// Limites client-side = miroir des défauts backend (GED_MAX_FILES_PER_UPLOAD
// 10, GED_MAX_FILE_SIZE_BYTES 50 Mo) — le serveur reste l'arbitre et ses 422
// (« Fichier trop volumineux : … », « Type incohérent : … », « Trop de
// fichiers : … ») sont affichées telles quelles.
//
// v2 (Task 10) : prop `parentDocument` — mode « version/avenant » (ruling 6) :
// titre dédié, type du parent pré-sélectionné, part `parent_document_id`
// envoyée à l'upload (la fiche liée du parent est réutilisée si aucune
// fiche n'est passée). La saisie metadata reste dans le dialogue d'édition
// (ruling 5) ; le hook transporte `metadata` si un jour nécessaire.
const MAX_FILES = 10
const MAX_SIZE_BYTES = 50 * 1024 * 1024
const sizeLabel = `${Math.round(MAX_SIZE_BYTES / (1024 * 1024))} Mo`

export default function DocumentUpload({ person = null, parentDocument = null, types = [], onClose, onUploaded }) {
  const [files, setFiles] = useState([])
  const [dragActive, setDragActive] = useState(false)
  const [localError, setLocalError] = useState(null)
  const inputRef = useRef(null)

  const { upload, uploading, progress } = useDocumentUpload({
    invalidateKeys: [['documents'], ['person']],
  })

  const allowedTypes = useMemo(
    () =>
      types.filter(
        (type) =>
          type.actif &&
          (!person || type.applies_to === 'both' || type.applies_to === person.kind),
      ),
    [types, person],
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
    setFiles((previous) => previous.filter((file) => file !== target))
  }

  const submit = async (event) => {
    event.preventDefault()
    setLocalError(null)
    if (files.length === 0) {
      setLocalError(new Error('Ajoutez au moins un fichier.'))
      return
    }
    if (!typeId) {
      setLocalError(new Error('Choisissez un type de document.'))
      return
    }
    try {
      const created = await upload({
        files,
        fields: {
          type_id: typeId,
          person_id: person?.id ?? parentDocument?.person_id,
          date_debut: dateDebut,
          date_fin: dateFin,
          notes: notes.trim(),
          parent_document_id: parentDocument?.id,
        },
      })
      onUploaded?.(created)
      onClose()
    } catch (error) {
      setLocalError(error)
    }
  }

  return (
    <div className="hub-modal-backdrop" onClick={uploading ? undefined : onClose}>
      <div
        className="hub-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Déposer des documents"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">
            {parentDocument
              ? `Ajouter une version — ${parentDocument.titre}`
              : person
                ? `Déposer des documents — ${person.nom} ${person.prenom}`
                : 'Déposer des documents'}
          </h2>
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

          <div
            className={`ged-dropzone${dragActive ? ' ged-dropzone--active' : ''}`}
            role="button"
            tabIndex={0}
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
            <FileUp size={24} strokeWidth={1.5} aria-hidden="true" />
            <p style={{ margin: 0, fontWeight: 'var(--hub-font-weight-medium)' }}>
              Glissez-déposez vos fichiers ici
            </p>
            <p style={{ margin: 0, color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
              ou cliquez pour parcourir — {sizeLabel} max par fichier, {MAX_FILES} fichiers max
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

          {files.length > 0 && (
            <ul style={{ listStyle: 'none', margin: 'var(--hub-space-3) 0', padding: 0 }}>
              {files.map((file) => (
                <li
                  key={`${file.name}:${file.size}`}
                  style={{
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 'var(--hub-space-2)',
                    padding: 'var(--hub-space-2) 0',
                    borderBottom: '1px solid var(--hub-color-border)',
                  }}
                >
                  <span style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis' }}>
                    {file.name}
                    <span style={{ color: 'var(--hub-color-muted)', marginLeft: 8 }}>
                      {(file.size / 1024 / 1024).toFixed(1)} Mo
                    </span>
                  </span>
                  <button
                    type="button"
                    className="hub-icon-button"
                    aria-label={`Retirer ${file.name}`}
                    onClick={() => removeFile(file)}
                    disabled={uploading}
                  >
                    <X size={14} />
                  </button>
                </li>
              ))}
            </ul>
          )}

          <label className="hub-field">
            <span className="hub-label">Type de document *</span>
            <select
              className="hub-select"
              value={typeId}
              onChange={(event) => setTypeId(event.target.value)}
            >
              <option value="">Choisir un type…</option>
              {allowedTypes.map((type) => (
                <option key={type.id} value={type.id}>
                  {type.libelle}
                  {!person &&
                    (type.applies_to !== 'both'
                      ? ` (fiche ${type.applies_to === 'client' ? 'cliente' : 'salarié'} requise)`
                      : '')}
                </option>
              ))}
            </select>
            {!person && (
              <p style={{ margin: '4px 0 0', color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                Sans fiche liée, seuls les types « tous » sont acceptés (document général).
              </p>
            )}
          </label>

          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 'var(--hub-space-3)' }}>
            <label className="hub-field">
              <span className="hub-label">Date de début</span>
              <input
                type="date"
                className="hub-input"
                value={dateDebut}
                onChange={(event) => setDateDebut(event.target.value)}
              />
            </label>
            <label className="hub-field">
              <span className="hub-label">Date de fin (échéance)</span>
              <input
                type="date"
                className="hub-input"
                value={dateFin}
                onChange={(event) => setDateFin(event.target.value)}
              />
            </label>
          </div>

          <label className="hub-field">
            <span className="hub-label">Notes</span>
            <textarea
              className="hub-input"
              rows={2}
              value={notes}
              onChange={(event) => setNotes(event.target.value)}
            />
          </label>

          {uploading && (
            <div>
              <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 'var(--hub-font-size-sm)', color: 'var(--hub-color-muted)' }}>
                <span>Envoi en cours…</span>
                <span>{progress} %</span>
              </div>
              <div className="ged-progress" role="progressbar" aria-valuenow={progress} aria-valuemin={0} aria-valuemax={100}>
                <div style={{ width: `${progress}%` }} />
              </div>
            </div>
          )}
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={uploading}>
            Annuler
          </button>
          <button
            type="button"
            className="hub-button"
            onClick={submit}
            disabled={uploading || files.length === 0}
          >
            {uploading ? `Envoi… ${progress} %` : files.length > 1 ? `Déposer ${files.length} documents` : 'Déposer le document'}
          </button>
        </div>
      </div>
    </div>
  )
}
