// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 POULIDOR Audit & Développement (Valérian Poulidor)

// Fiche personne — variante 1 « bandeau + tableau plein largeur » (design
// 2026-12-02-fiche-personne, Task 3, spec §5.3, maquette validée) :
// - bandeau identité : initiales (avatar), nom + pill kind, référence
//   dossier, statut active/inactive ; actions Modifier / Désactiver
//   visibles seulement si le rôle passe le seuil courant `persons_crud`
//   (useThresholds — le front ne devine aucun seuil) ; dialog d'édition
//   miroir PersonsAdmin + ConfirmDialog pour la désactivation ;
// - chips méta : dossier, nb documents (GET /api/documents/stats?ext_id= —
//   compteur SQL exact, habilitations serveur), dernier dépôt (created_at
//   du 1er item de la 1re page, tri created_at DESC serveur), notes —
//   chip affichée seulement si la clé est PRÉSENTE dans le payload (ruling
//   02/12 : `notes` est omise — pas null — quand l'appelant est sous le
//   seuil `persons_crud`, test d'appartenance `in`, jamais `?? null`) ;
// - documents rattachés : GET /api/documents?ext_id=&ext_kind= (keyset,
//   pagination réutilisée miroir DocumentsView — pile de curseurs),
//   colonnes miroir via DocumentsTable (échéance ⚠ comprise), filtre local
//   client sur la page affichée (la pagination reste serveur) ;
//   habilitations domaine appliquées SERVEUR (fail-closed inchangé).
// - « Déposer pour cette personne » : visible si le rôle passe le seuil
//   `documents_upload` → DocumentUpload pré-rempli (prop `identity`, même
//   mécanisme que le mode version) ;
// - retour vers la liste : la recherche vit dans PersonsView, l'état est
//   conservé.
//
// Périmètre documents (consultation) : visualiser + télécharger — les
// écritures (édition, archivage, suppression) restent dans l'onglet
// Documents (non-goal spec §2 : pas de refonte de la vue Documents).
import { useEffect, useMemo, useState } from 'react'
import { ArrowLeft, FileUp, Pencil, Search, UserRound } from 'lucide-react'
import { useApiMutation, useApiQuery, useAuth } from '@poulidor/hub-socle'
import { formatDate } from '../lib/format.js'
import useThresholds, { atLeast } from '../hooks/useThresholds.js'
import { useDocumentActions } from '../hooks/useDocumentActions.js'
import ConfirmDialog from './ConfirmDialog.jsx'
import DocumentUpload from './DocumentUpload.jsx'
import DocumentsTable from './DocumentsTable.jsx'
import KeysetPagination from './KeysetPagination.jsx'
import PdfViewer from './PdfViewer.jsx'

const KIND_LABELS = { client: 'Client', salarie: 'Salarié' }
const PAGE_SIZE = 20

// Dialogue d'édition — miroir PersonEditForm de PersonsAdmin (nom, prénom,
// référence dossier ; kind affiché mais non éditable v1). Différence
// voulue : `notes` est RETRANSMISE telle quelle — le PUT est un
// remplacement complet, l'omission de la clé la remettrait à NULL côté
// serveur alors que l'appelant (≥ seuil crud) la voit dans le payload.
function PersonEditForm({ person, notes, onClose }) {
  const [nom, setNom] = useState(person.nom ?? '')
  const [prenom, setPrenom] = useState(person.prenom ?? '')
  const [dossierRef, setDossierRef] = useState(person.dossierRef ?? '')

  const updatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    // Miroir PersonsAdmin + ['person'] (le détail de la fiche ouverte).
    invalidateKeys: [['person'], ['persons'], ['persons-lookup'], ['documents'], ['document']],
    mutationOptions: { onSuccess: onClose },
  })

  const submit = (event) => {
    event.preventDefault()
    if (!nom.trim() || !prenom.trim() || updatePerson.isPending) return
    updatePerson.mutate({
      id: person.id ?? person.extId,
      body: {
        kind: person.kind,
        nom: nom.trim(),
        prenom: prenom.trim(),
        // Chaîne vide → clé omise → remise à NULL côté serveur.
        dossierRef: dossierRef.trim() || undefined,
        // Préservation (voir en-tête) : string → renvoyée, null → clé
        // absente (JSON lâche les undefined) — remise à NULL, sans effet.
        notes: notes ?? undefined,
      },
    })
  }

  return (
    <div className="hub-modal-backdrop" onClick={updatePerson.isPending ? undefined : onClose}>
      <div
        className="hub-modal hub-modal--sm"
        role="dialog"
        aria-modal="true"
        aria-label="Modifier la personne"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="hub-modal-header">
          <h2 className="hub-modal-title">Modifier « {[person.nom, person.prenom].filter(Boolean).join(' ')} »</h2>
        </div>
        {/* Entrée = soumission native (review) : les champs vivent dans un
            <form>. ≥ 2 champs texte → l'Entrée seule ne soumet pas sans
            bouton submit ; le bouton Enregistrer reste dans le footer HORS
            form — layout flex hub-modal préservé (body/footer enfants
            directs) — et y est associé via l'attribut `form` (id unique :
            miroir PersonsAdmin, jamais deux dialogs montés en même temps). */}
        <div className="hub-modal-body">
          <form id="person-edit-form-fiche" onSubmit={submit}>
            {updatePerson.error && (
              <div className="hub-alert hub-alert-danger" role="alert" style={{ marginBottom: 'var(--hub-space-3)' }}>
                {updatePerson.error.message}
              </div>
            )}
            <label className="hub-field">
              <span className="hub-label">Nom *</span>
              <input className="hub-input" value={nom} onChange={(event) => setNom(event.target.value)} autoFocus />
            </label>
            <label className="hub-field">
              <span className="hub-label">Prénom *</span>
              <input className="hub-input" value={prenom} onChange={(event) => setPrenom(event.target.value)} />
            </label>
            <label className="hub-field">
              <span className="hub-label">Référence dossier (optionnel)</span>
              <input
                className="hub-input"
                value={dossierRef}
                onChange={(event) => setDossierRef(event.target.value)}
                placeholder="Désambiguïsation des homonymes"
              />
              <span className="text-muted text-xs">
                Propagée aux documents rattachés (snapshot nom/prénom) et à la recherche Meili.
              </span>
            </label>
          </form>
        </div>
        <div className="hub-modal-footer">
          <button type="button" className="hub-button hub-button-secondary" onClick={onClose} disabled={updatePerson.isPending}>
            Annuler
          </button>
          <button
            type="submit"
            form="person-edit-form-fiche"
            className="hub-button"
            disabled={updatePerson.isPending || !nom.trim() || !prenom.trim()}
          >
            {updatePerson.isPending ? 'Enregistrement…' : 'Enregistrer'}
          </button>
        </div>
      </div>
    </div>
  )
}

export default function PersonFiche({ person, onBack }) {
  const { getAppRole } = useAuth()
  const thresholds = useThresholds()
  const role = getAppRole()
  // Seuils courants : fail-closed tant que GET /api/thresholds n'a pas
  // répondu (boutons cachés, jamais devinés).
  const canCrud = atLeast(role, thresholds?.persons_crud)
  const canUpload = atLeast(role, thresholds?.documents_upload)

  const extId = person.extId
  // Fiche complète (gate seuil `persons_lookup` côté serveur) — le seed
  // (lookup) pré-remplit l'affichage pendant le chargement.
  const ficheQuery = useApiQuery({
    queryKey: ['person', extId],
    endpoint: `/api/persons/${extId}`,
    auth: true,
  })
  const fiche = ficheQuery.data ?? null
  // `notes` ABSENTE du payload sous le seuil persons_crud (ruling 02/12) :
  // test d'appartenance — distingue « non exposée » de « null ».
  const notes = fiche && 'notes' in fiche ? fiche.notes : null

  const kind = fiche?.kind ?? person.kind
  const nom = fiche?.nom ?? person.nom
  const prenom = fiche?.prenom ?? person.prenom
  const dossierRef = fiche?.dossierRef ?? person.dossierRef
  const displayName = [nom, prenom].filter(Boolean).join(' ')
  const initials = [nom, prenom]
    .filter(Boolean)
    .map((part) => part.trim().charAt(0).toUpperCase())
    .join('')
    .slice(0, 2)

  // Compteur exact (chip « Documents ») : route stats dédiée, mêmes
  // filtres/habilitations que la liste — sous ['documents'] pour suivre
  // les invalidations des dépôts.
  const statsQuery = useApiQuery({
    queryKey: ['documents', 'stats', { ext_id: extId, ext_kind: kind }],
    endpoint: '/api/documents/stats',
    params: { ext_id: extId, ext_kind: kind },
    auth: true,
  })
  const documentsTotal = statsQuery.data?.total

  // Documents rattachés — keyset (miroir DocumentsView) : pile de
  // curseurs, chaque page une entrée de cache ; aucun total (route stats
  // ci-dessus pour la chip).
  const [cursorStack, setCursorStack] = useState([])
  const cursor = cursorStack.length > 0 ? cursorStack[cursorStack.length - 1] : ''
  const documentsQuery = useApiQuery({
    queryKey: ['documents', { ext_id: extId, ext_kind: kind }, cursor],
    endpoint: '/api/documents',
    params: { ext_id: extId, ext_kind: kind, cursor: cursor || undefined, page_size: PAGE_SIZE },
    auth: true,
  })
  const documents = Array.isArray(documentsQuery.data?.items) ? documentsQuery.data.items : []
  const pushCursor = () => {
    const nextCursor = documentsQuery.data?.next_cursor
    if (!nextCursor) return
    setCursorStack((stack) =>
      stack[stack.length - 1] !== nextCursor ? [...stack, nextCursor] : stack,
    )
  }
  const popCursor = () => setCursorStack((stack) => stack.slice(0, -1))

  // Chip « Dernier dépôt » : created_at du 1er item (tri created_at DESC
  // serveur) — capturé sur la PREMIÈRE page seulement pour ne pas bouger
  // quand l'utilisateur feuillète ; l'état survit à la navigation keyset
  // et se rafraîchit à chaque refetch de la 1re page (dépôt, édition).
  const [lastDeposit, setLastDeposit] = useState(null)
  const firstPageItem = cursorStack.length === 0 ? documents[0] : null
  useEffect(() => {
    if (firstPageItem) setLastDeposit(firstPageItem.created_at ?? null)
  }, [firstPageItem])

  // Filtre LOCAL sur la page affichée (spec §5.3) : aucun paramètre serveur
  // — la pagination keyset reste entière, le filtre ne porte que sur les
  // ≤ PAGE_SIZE items rendus.
  const [filterInput, setFilterInput] = useState('')
  const filteredDocuments = useMemo(() => {
    const needle = filterInput.trim().toLowerCase()
    if (!needle) return documents
    return documents.filter((doc) =>
      [doc.titre, doc.filename, doc.personName, doc.person_name, doc.type_libelle].some(
        (value) => typeof value === 'string' && value.toLowerCase().includes(needle),
      ),
    )
  }, [documents, filterInput])

  // Types (filtre du dépôt + libellés des métadonnées) — miroir
  // DocumentsView.
  const typesQuery = useApiQuery({
    queryKey: ['document-types'],
    endpoint: '/api/document-types',
    auth: true,
  })
  const types = Array.isArray(typesQuery.data) ? typesQuery.data : []

  // Actions documents : télécharger + visualiser (viewer PDF embarqué) —
  // la consultation seule (canWrite=false masque les écritures de ligne,
  // qui restent dans l'onglet Documents). useDocumentActions donne le
  // téléchargement + le banner d'erreur partagé.
  const actions = useDocumentActions()
  const [viewerDoc, setViewerDoc] = useState(null)
  const [uploadOpen, setUploadOpen] = useState(false)

  // Édition / désactivation : réservées au seuil persons_crud (boutons
  // cachés sinon — le serveur re-vérifie, 403 bannalisé si contourné).
  // Sentinelle d'édition = FICHE (snapshot au clic, review) : plus de
  // booléen nu — null = dialog fermé, la vérité d'état est explicite.
  const [editing, setEditing] = useState(null)
  const [toDeactivate, setToDeactivate] = useState(null)
  const deactivatePerson = useApiMutation({
    endpoint: ({ id, body }) => `/api/persons/${id}`,
    method: 'PUT',
    invalidateKeys: [['person'], ['persons'], ['persons-lookup'], ['documents'], ['document']],
  })

  const fullNames = { kind, nom, prenom, dossierRef: dossierRef || undefined }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-4)' }}>
      {/* Bandeau identité */}
      <section className="hub-panel hub-panel--padded" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-3)' }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-3)', flexWrap: 'wrap' }}>
          <button
            type="button"
            className="hub-button hub-button-secondary hub-button--sm"
            onClick={onBack}
          >
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
              <ArrowLeft size={14} className="hub-icon" aria-hidden="true" />
              Retour
            </span>
          </button>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-3)', flexWrap: 'wrap' }}>
          <div
            aria-hidden="true"
            style={{
              width: 48,
              height: 48,
              borderRadius: '50%',
              flexShrink: 0,
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
              background: 'var(--hub-color-primary-soft)',
              color: 'var(--hub-color-primary-strong)',
              fontWeight: 'var(--hub-font-weight-semibold)',
            }}
          >
            {initials || <UserRound size={20} className="hub-icon" />}
          </div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-1)', minWidth: 0 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--hub-space-2)', flexWrap: 'wrap' }}>
              <h1 style={{ margin: 0, fontSize: 'var(--hub-font-size-lg)' }}>{displayName || '…'}</h1>
              <span className="hub-badge hub-badge--pill">{KIND_LABELS[kind] ?? kind}</span>
              {fiche &&
                (fiche.actif ? (
                  <span className="hub-badge hub-badge-success">Active</span>
                ) : (
                  <span className="hub-badge">Inactive</span>
                ))}
            </div>
            {dossierRef && (
              <span style={{ color: 'var(--hub-color-muted)', fontSize: 'var(--hub-font-size-sm)' }}>
                Référence dossier : {dossierRef}
              </span>
            )}
          </div>
          {/* canCrud côté rôle/seuils seulement — tant que la fiche n'est
              pas chargée (ou en erreur), les boutons restent INACTIFS :
              PUT = remplacement complet et `notes` vaut null avant la
              réponse → un PUT pendant le chargement (ou après une erreur
              de fiche) remettrait notes à NULL (review Important #2). */}
          {canCrud && (
            <div style={{ marginLeft: 'auto', display: 'flex', gap: 'var(--hub-space-2)' }}>
              <button
                type="button"
                className="hub-button hub-button-secondary"
                onClick={() => setEditing(person)}
                disabled={ficheQuery.isPending || ficheQuery.isError}
                title="Modifier la personne"
              >
                <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                  <Pencil size={14} className="hub-icon" aria-hidden="true" />
                  Modifier
                </span>
              </button>
              <button
                type="button"
                className="hub-button hub-button--danger"
                onClick={() => setToDeactivate(true)}
                disabled={ficheQuery.isPending || ficheQuery.isError || deactivatePerson.isPending}
                title="Désactiver la fiche (disparaît de la recherche, documents conservés)"
              >
                Désactiver
              </button>
            </div>
          )}
        </div>

        {/* Chips méta — notes seulement si la clé est présente (payload */}
        {/* filtré sous le seuil crud), contenu complet au survol. */}
        <div style={{ display: 'flex', gap: 'var(--hub-space-2)', flexWrap: 'wrap' }}>
          {dossierRef && (
            <span className="hub-badge hub-badge--pill" title="Référence dossier">
              Dossier {dossierRef}
            </span>
          )}
          <span className="hub-badge hub-badge--pill" title="Documents rattachés à cette personne (habilitations appliquées)">
            {/* Erreur du compteur (review) : état EXPLICITE — plus de
                spinner infini (« Documents… » ne part jamais quand la
                requête a échoué, les erreurs de query ne se retentent
                pas seules). */}
            {statsQuery.error
              ? 'Documents — indisponible'
              : documentsTotal === undefined
                ? 'Documents…'
                : `${documentsTotal} document${documentsTotal > 1 ? 's' : ''}`}
          </span>
          {lastDeposit && (
            <span className="hub-badge hub-badge--pill" title="Dernier dépôt">
              Dernier dépôt {formatDate(lastDeposit)}
            </span>
          )}
          {notes && (
            <span className="hub-badge hub-badge--pill" title={notes}>
              Notes
            </span>
          )}
        </div>

        {ficheQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger la fiche : {ficheQuery.error.message}
          </div>
        )}
        {/* Erreur de désactivation AFFICHÉE HORS dialog : onSettled ferme
            le ConfirmDialog même en échec et ConfirmDialog démonte ses
            children à open=false — un banner in-dialog serait avalé
            (review Important #1, miroir PersonsAdmin). */}
        {deactivatePerson.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {deactivatePerson.error.message}
          </div>
        )}
      </section>

      {/* Documents rattachés */}
      <section className="hub-panel hub-panel--padded" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--hub-space-3)' }}>
        <div className="hub-toolbar">
          <h2 style={{ margin: 0, fontSize: 'var(--hub-font-size-lg)' }}>Documents rattachés</h2>
          <div className="hub-search-input-wrapper" style={{ maxWidth: 300 }}>
            <span className="hub-search-input-icon" aria-hidden="true">
              <Search size={16} className="hub-icon" />
            </span>
            <input
              className="hub-input hub-search-input"
              value={filterInput}
              onChange={(event) => setFilterInput(event.target.value)}
              placeholder="Filtrer la page (titre, fichier)…"
              aria-label="Filtrer les documents de la page affichée"
            />
          </div>
          {canUpload && (
            <button
              type="button"
              className="hub-button"
              style={{ marginLeft: 'auto' }}
              onClick={() => setUploadOpen(true)}
            >
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--hub-space-2)' }}>
                <FileUp size={16} className="hub-icon" aria-hidden="true" />
                Déposer pour cette personne
              </span>
            </button>
          )}
        </div>

        {actions.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            {actions.error.message}
          </div>
        )}
        {documentsQuery.error && (
          <div className="hub-alert hub-alert-danger" role="alert">
            Impossible de charger les documents : {documentsQuery.error.message}
          </div>
        )}

        {documentsQuery.isLoading ? (
          <p style={{ color: 'var(--hub-color-muted)' }}>Chargement des documents…</p>
        ) : (
          <>
            <DocumentsTable
              documents={filteredDocuments}
              canWrite={false}
              emptyLabel={
                filterInput.trim()
                  ? 'Aucun document ne correspond au filtre (page affichée)'
                  : 'Aucun document rattaché à cette personne'
              }
              onView={setViewerDoc}
              onDownload={actions.download}
              types={types}
            />
            <KeysetPagination
              hasMore={documentsQuery.data?.has_more === true}
              canPrev={cursorStack.length > 0}
              onPrev={popCursor}
              onNext={pushCursor}
            />
          </>
        )}
      </section>

      {/* Viewer PDF embarqué (miroir DocumentsView, consultation seule). */}
      {viewerDoc && (
        <PdfViewer
          doc={viewerDoc}
          query={null}
          onClose={() => setViewerDoc(null)}
          onDownload={actions.download}
          types={types}
        />
      )}

      {uploadOpen && (
        <DocumentUpload
          identity={{ kind, extId, nom, prenom }}
          types={types}
          onClose={() => setUploadOpen(false)}
        />
      )}

      {editing && (
        <PersonEditForm
          person={{ ...editing, ...fullNames, id: extId }}
          notes={notes}
          onClose={() => setEditing(null)}
        />
      )}

      <ConfirmDialog
        open={Boolean(toDeactivate)}
        title={`Désactiver « ${displayName} » ?`}
        confirmLabel="Désactiver"
        pending={deactivatePerson.isPending}
        onClose={() => setToDeactivate(null)}
        onConfirm={() => {
          if (!toDeactivate) return
          // PUT complet (miroir PersonsAdmin) + notes retransmises (même
          // raisonnement que l'édition : le remplacement ne doit pas
          // effacer ce que l'appelant voit).
          deactivatePerson.mutate(
            {
              id: extId,
              body: {
                kind,
                nom,
                prenom,
                dossierRef: dossierRef || undefined,
                actif: false,
                notes: notes ?? undefined,
              },
            },
            { onSettled: () => setToDeactivate(null) },
          )
        }}
      >
        <p>
          Les documents rattachés conservent leur rattachement, mais la personne n'apparaîtra plus
          dans la recherche.
        </p>
      </ConfirmDialog>
    </div>
  )
}
